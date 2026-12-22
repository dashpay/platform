//! Reading and writing one record of smart contract storage, and what a write is estimated to
//! cost.

use crate::drive::contract::paths::{contract_other_path_vec, contract_root_path_vec};
use crate::drive::smart_contracts::paths::{parse_due_key, ContractPart, SmartContractTree};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::fees::op::LowLevelDriveOperation::GroveOperation;
use crate::query::Query;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::grove_operations::{BatchDeleteApplyType, DirectQueryType};
use crate::util::storage_flags::StorageFlags;
use dpp::identifier::Identifier;
use dpp::prelude::TimestampMillis;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::version::drive_versions::DriveVersion;
use grovedb::batch::{KeyInfoPath, QualifiedGroveDbOp};
use grovedb::query_result_type::QueryResultType;
use grovedb::EstimatedLayerCount::{EstimatedLevel, PotentiallyAtMaxElements};
use grovedb::EstimatedLayerSizes::{AllItems, AllSubtrees, Mix};
use grovedb::EstimatedSumTrees::{AllSumTrees, NoSumTrees, SomeSumTrees};
use grovedb::{
    Element, EstimatedLayerInformation, MaybeTree, PathQuery, QueryItem, SizedQuery,
    TransactionArg, TreeType,
};
use grovedb_path::SubtreePath;

/// The bytes of a contract's execution state, with a version waiting.
const ESTIMATED_STATE_BYTES: u32 = 160;
/// The bytes of an entry of a queue, whose key says everything.
const ESTIMATED_QUEUE_ENTRY_BYTES: u32 = 8;

impl Drive {
    /// The bytes stored under a key of a tree of smart contract storage.
    pub(super) fn read_smart_contract_item(
        &self,
        tree: SmartContractTree,
        key: &[u8],
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        drive_version: &DriveVersion,
    ) -> Result<Option<Vec<u8>>, Error> {
        let path = tree.path();
        self.grove_get_raw_optional_item(
            SubtreePath::from(path.as_slice()),
            key,
            DirectQueryType::StatefulDirectQuery,
            transaction,
            drive_operations,
            drive_version,
        )
    }

    /// The record stored under a key of a tree of smart contract storage.
    pub(super) fn read_smart_contract_record<T: PlatformDeserializableTrusted>(
        &self,
        tree: SmartContractTree,
        key: &[u8],
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        drive_version: &DriveVersion,
    ) -> Result<Option<T>, Error> {
        self.read_smart_contract_item(tree, key, transaction, drive_operations, drive_version)?
            .map(|bytes| T::deserialize_from_bytes_trusted(&bytes))
            .transpose()
            .map_err(Error::from)
    }

    /// Who paid for what is stored under a key of a tree of smart contract storage.
    pub(super) fn read_smart_contract_storage_payer(
        &self,
        tree: SmartContractTree,
        key: &[u8],
        transaction: TransactionArg,
        drive_version: &DriveVersion,
    ) -> Result<Option<[u8; 32]>, Error> {
        let path = tree.path();
        let stored = self.grove_get_raw_optional(
            SubtreePath::from(path.as_slice()),
            key,
            DirectQueryType::StatefulDirectQuery,
            transaction,
            &mut vec![],
            drive_version,
        )?;
        let flags = stored
            .as_ref()
            .map(|element| StorageFlags::map_some_element_flags_ref(element.get_flags()))
            .transpose()?
            .flatten();
        Ok(flags.and_then(|flags| flags.owner_id().copied()))
    }

    /// The sum stored under a key of a tree of smart contract storage.
    pub(super) fn read_smart_contract_sum(
        &self,
        tree: SmartContractTree,
        key: &[u8],
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        drive_version: &DriveVersion,
    ) -> Result<Option<i64>, Error> {
        let path = tree.path();
        match self.grove_get_raw_optional(
            SubtreePath::from(path.as_slice()),
            key,
            DirectQueryType::StatefulDirectQuery,
            transaction,
            drive_operations,
            drive_version,
        )? {
            None => Ok(None),
            Some(Element::SumItem(sum, _)) => Ok(Some(sum)),
            Some(Element::SumTree(_, sum, _)) => Ok(Some(sum)),
            Some(_) => Err(Error::Drive(DriveError::CorruptedDriveState(format!(
                "{tree:?} holds something that is not a sum under 0x{}",
                hex::encode(key)
            )))),
        }
    }

    /// The first `limit` records of a tree of smart contract storage whose keys `range` holds.
    pub(super) fn read_smart_contract_range(
        &self,
        tree: SmartContractTree,
        range: QueryItem,
        limit: u16,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        drive_version: &DriveVersion,
    ) -> Result<Vec<(Vec<u8>, Element)>, Error> {
        if limit == 0 {
            return Ok(vec![]);
        }
        let path_query = PathQuery::new(
            tree.path(),
            SizedQuery::new(Query::new_single_query_item(range), Some(limit), None),
        );
        Ok(self
            .grove_get_raw_path_query(
                &path_query,
                transaction,
                QueryResultType::QueryKeyElementPairResultType,
                drive_operations,
                drive_version,
            )?
            .0
            .to_key_elements())
    }

    /// The first `limit` entries of a queue that are due at `time_ms` or before: when, and the
    /// ids that follow the time in the key.
    pub(super) fn read_due_in_smart_contract_queue<const IDS: usize>(
        &self,
        queue: SmartContractTree,
        time_ms: TimestampMillis,
        limit: u16,
        transaction: TransactionArg,
        drive_version: &DriveVersion,
    ) -> Result<Vec<(TimestampMillis, [Identifier; IDS])>, Error> {
        self.read_smart_contract_range(
            queue,
            due_until(time_ms),
            limit,
            transaction,
            &mut vec![],
            drive_version,
        )?
        .into_iter()
        .map(|(key, _)| parse_due_key(&key).ok_or_else(|| corrupted_key(queue, &key)))
        .collect()
    }

    /// Writes elements under keys of trees of smart contract storage, in their order.
    pub(super) fn write_smart_contract_elements_operations(
        elements: impl IntoIterator<Item = (SmartContractTree, Vec<u8>, Element)>,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        drive_version: &DriveVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        elements
            .into_iter()
            .map(|(tree, key, element)| {
                Self::write_smart_contract_element_operation(
                    tree,
                    key,
                    element,
                    estimated_costs_only_with_layer_info,
                    drive_version,
                )
            })
            .collect()
    }

    /// Writes an element under a key of a tree of smart contract storage, whether or not there
    /// is one.
    pub(super) fn write_smart_contract_element_operation(
        tree: SmartContractTree,
        key: Vec<u8>,
        element: Element,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        drive_version: &DriveVersion,
    ) -> Result<LowLevelDriveOperation, Error> {
        if let Some(layers) = estimated_costs_only_with_layer_info {
            Self::add_estimation_costs_for_smart_contract_tree(
                tree,
                item_bytes(&element),
                layers,
                drive_version,
            )?;
        }
        Ok(GroveOperation(
            QualifiedGroveDbOp::insert_or_replace_op(tree.path(), key, element)
                .dont_check_for_backwards_references(),
        ))
    }

    /// Deletes what is under a key of a tree of smart contract storage, which must be there.
    ///
    /// # Parameters
    /// - `value_bytes`: how long the value is, which an estimate cannot look up.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn delete_smart_contract_element_operations(
        &self,
        tree: SmartContractTree,
        key: &[u8],
        value_bytes: u32,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        drive_version: &DriveVersion,
    ) -> Result<(), Error> {
        let apply_type = match estimated_costs_only_with_layer_info {
            Some(layers) => {
                Self::add_estimation_costs_for_smart_contract_tree(
                    tree,
                    value_bytes,
                    layers,
                    drive_version,
                )?;
                BatchDeleteApplyType::StatelessBatchDelete {
                    in_tree_type: tree.tree_type(),
                    estimated_key_size: key.len() as u32,
                    estimated_value_size: value_bytes,
                }
            }
            None => BatchDeleteApplyType::StatefulBatchDelete {
                is_known_to_be_subtree_with_sum: Some(MaybeTree::NotTree),
            },
        };
        let path = tree.path();
        self.batch_delete(
            SubtreePath::from(path.as_slice()),
            key,
            apply_type,
            transaction,
            drive_operations,
            drive_version,
        )
    }

    /// Adds the layers a write to a tree of smart contract storage goes through.
    ///
    /// # Parameters
    /// - `value_bytes`: how long the written value is.
    pub(super) fn add_estimation_costs_for_smart_contract_tree(
        tree: SmartContractTree,
        value_bytes: u32,
        layers: &mut EstimatedLayers,
        drive_version: &DriveVersion,
    ) -> Result<(), Error> {
        Self::add_estimation_costs_for_levels_up_to_contract(layers, drive_version)?;
        if let SmartContractTree::Contract { contract_id, part } = tree {
            layers.insert(
                known_path(contract_root_path_vec(contract_id.as_slice())),
                EstimatedLayerInformation {
                    tree_type: TreeType::NormalTree,
                    estimated_layer_count: EstimatedLevel(1, false),
                    estimated_layer_sizes: AllSubtrees(1, NoSumTrees, None),
                },
            );
            // Three lists of the moderators and two more trees beside the executable one, and
            // the version of the contract beside its state.
            layers.insert(
                known_path(contract_other_path_vec(contract_id.as_slice())),
                EstimatedLayerInformation {
                    tree_type: TreeType::NormalTree,
                    estimated_layer_count: EstimatedLevel(2, false),
                    estimated_layer_sizes: Mix {
                        subtrees_size: Some((
                            1,
                            NoSumTrees,
                            Some(StorageFlags::approximate_size(true, None)),
                            6,
                        )),
                        items_size: Some((1, ESTIMATED_STATE_BYTES, None, 2)),
                        items_with_sum_item_size: None,
                        references_size: None,
                        references_with_sum_item_size: None,
                    },
                },
            );
            if part.is_none() {
                return Ok(());
            }
        }
        let mut parent = Some(tree);
        while let Some(tree) = parent {
            if let Some(layer) = tree.estimated_layer(value_bytes) {
                layers.insert(known_path(tree.path()), layer);
            }
            parent = tree.parent();
        }
        Ok(())
    }
}

fn known_path(path: Vec<Vec<u8>>) -> KeyInfoPath {
    KeyInfoPath::from_known_owned_path(path)
}

fn item_bytes(element: &Element) -> u32 {
    match element {
        Element::Item(value, _) => value.len() as u32,
        _ => ESTIMATED_QUEUE_ENTRY_BYTES,
    }
}

impl SmartContractTree {
    fn tree_type(&self) -> TreeType {
        match self {
            SmartContractTree::Root
            | SmartContractTree::AllCredits
            | SmartContractTree::Credits { .. }
            | SmartContractTree::WipedCredits => TreeType::SumTree,
            _ => TreeType::NormalTree,
        }
    }

    /// The tree this one is in, as far as this module describes it.
    fn parent(&self) -> Option<SmartContractTree> {
        match self {
            SmartContractTree::Root => None,
            SmartContractTree::Contract { contract_id, part } => match part {
                None | Some(ContractPart::Executable) => None,
                Some(_) => Some(SmartContractTree::contract_part(
                    *contract_id,
                    ContractPart::Executable,
                )),
            },
            SmartContractTree::Credits { .. } => Some(SmartContractTree::AllCredits),
            SmartContractTree::Poll { .. } => Some(SmartContractTree::Polls),
            SmartContractTree::PollVotes { poll_id } => {
                Some(SmartContractTree::Poll { poll_id: *poll_id })
            }
            SmartContractTree::DueActivations
            | SmartContractTree::AllCredits
            | SmartContractTree::PollDeadlines
            | SmartContractTree::PollsByVotes(_)
            | SmartContractTree::DueJobs
            | SmartContractTree::WipedCredits
            | SmartContractTree::Polls
            | SmartContractTree::Wipes
            | SmartContractTree::ReceiptDeadlines => Some(SmartContractTree::Root),
        }
    }

    /// What an estimate assumes about this tree when a value of `value_bytes` is written to it
    /// or below it.
    fn estimated_layer(&self, value_bytes: u32) -> Option<EstimatedLayerInformation> {
        let (count, sizes) = match self {
            SmartContractTree::Contract { part, .. } => match (*part)? {
                ContractPart::Executable => {
                    (EstimatedLevel(2, false), AllSubtrees(1, NoSumTrees, None))
                }
                ContractPart::Versions => {
                    (EstimatedLevel(4, false), AllItems(4, value_bytes, None))
                }
                ContractPart::Modules => {
                    (EstimatedLevel(6, false), AllItems(32, value_bytes, None))
                }
                ContractPart::Jobs | ContractPart::Receipts => (
                    PotentiallyAtMaxElements,
                    AllItems(
                        32,
                        value_bytes,
                        Some(StorageFlags::approximate_size(true, None)),
                    ),
                ),
            },
            SmartContractTree::Root => (
                EstimatedLevel(3, false),
                AllSubtrees(
                    1,
                    SomeSumTrees {
                        sum_trees_weight: 2,
                        big_sum_trees_weight: 0,
                        count_trees_weight: 0,
                        count_sum_trees_weight: 0,
                        non_sum_trees_weight: 8,
                        provable_sum_trees_weight: 0,
                        provable_count_trees_weight: 0,
                        provable_count_sum_trees_weight: 0,
                        provable_count_provable_sum_trees_weight: 0,
                        provable_count_provable_big_sum_trees_weight: 0,
                        count_big_sum_trees_weight: 0,
                        provable_big_sum_trees_weight: 0,
                    },
                    None,
                ),
            ),
            SmartContractTree::AllCredits => {
                (PotentiallyAtMaxElements, AllSubtrees(32, AllSumTrees, None))
            }
            SmartContractTree::Credits { .. } => (EstimatedLevel(4, false), AllItems(32, 9, None)),
            SmartContractTree::WipedCredits => (EstimatedLevel(4, false), AllItems(32, 9, None)),
            SmartContractTree::Polls => {
                (PotentiallyAtMaxElements, AllSubtrees(32, NoSumTrees, None))
            }
            SmartContractTree::Poll { .. } => (
                EstimatedLevel(1, false),
                Mix {
                    subtrees_size: Some((1, NoSumTrees, None, 1)),
                    items_size: Some((1, value_bytes, None, 1)),
                    items_with_sum_item_size: None,
                    references_size: None,
                    references_with_sum_item_size: None,
                },
            ),
            SmartContractTree::PollVotes { .. } => (
                EstimatedLevel(10, false),
                AllItems(32, ESTIMATED_QUEUE_ENTRY_BYTES, None),
            ),
            SmartContractTree::DueActivations | SmartContractTree::PollDeadlines => (
                EstimatedLevel(10, false),
                AllItems(40, ESTIMATED_QUEUE_ENTRY_BYTES, None),
            ),
            SmartContractTree::PollsByVotes(_) => (
                EstimatedLevel(10, false),
                AllItems(36, ESTIMATED_QUEUE_ENTRY_BYTES, None),
            ),
            SmartContractTree::Wipes => (
                EstimatedLevel(4, false),
                AllItems(32, ESTIMATED_QUEUE_ENTRY_BYTES, None),
            ),
            SmartContractTree::DueJobs | SmartContractTree::ReceiptDeadlines => (
                PotentiallyAtMaxElements,
                AllItems(72, ESTIMATED_QUEUE_ENTRY_BYTES, None),
            ),
        };
        Some(EstimatedLayerInformation {
            tree_type: self.tree_type(),
            estimated_layer_count: count,
            estimated_layer_sizes: sizes,
        })
    }
}

/// Everything a queue holds that is due at `time_ms` or before.
fn due_until(time_ms: TimestampMillis) -> QueryItem {
    match time_ms.checked_add(1) {
        Some(after) => QueryItem::RangeTo(..after.to_be_bytes().to_vec()),
        None => QueryItem::RangeFull(std::ops::RangeFull),
    }
}

pub(super) fn corrupted_key(tree: SmartContractTree, key: &[u8]) -> Error {
    Error::Drive(DriveError::CorruptedDriveState(format!(
        "{tree:?} holds 0x{}, which is not a key of it",
        hex::encode(key)
    )))
}
