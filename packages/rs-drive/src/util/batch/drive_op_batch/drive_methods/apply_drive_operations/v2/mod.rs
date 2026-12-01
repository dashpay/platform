use crate::util::batch::{DriveOperation, SystemOperationType};

use crate::drive::Drive;
use crate::error::{drive::DriveError, fee::FeeError, Error};
use crate::fees::op::LowLevelDriveOperation;

use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;

use grovedb::TransactionArg;

use dpp::version::PlatformVersion;

use crate::drive::{non_unique_key_hashes_tree_path_vec, RootTree};
use crate::util::batch::drive_op_batch::finalize_task::{
    DriveOperationFinalizationTasks, DriveOperationFinalizeTask,
};
use crate::util::estimated_layers::EstimatedLayers;
use grovedb::batch::key_info::KeyInfo::KnownKey;
use grovedb::batch::{GroveOp, KeyInfoPath};
use grovedb::Element;
use std::collections::HashMap;

/// The level of the root tree each root key sits on in protocol version 15's root shape, as
/// `drive/mod.rs` draws the root tree and a genesis at protocol version 15 builds it. The table
/// is protocol version 15's: a later protocol version whose root holds other trees prices with
/// a new generation and its own table.
const ROOT_KEY_LEVELS: [(u8, u32); 18] = [
    (RootTree::DataContractDocuments as u8, 0),
    (RootTree::Identities as u8, 1),
    (RootTree::Balances as u8, 1),
    (RootTree::Tokens as u8, 2),
    (RootTree::Pools as u8, 2),
    (RootTree::WithdrawalTransactions as u8, 2),
    (RootTree::Votes as u8, 2),
    (RootTree::NonUniquePublicKeyKeyHashesToIdentities as u8, 3),
    (RootTree::UniquePublicKeyHashesToIdentities as u8, 3),
    (RootTree::PreFundedSpecializedBalances as u8, 3),
    (RootTree::AddressBalances as u8, 3),
    (RootTree::SpentAssetLockTransactions as u8, 3),
    (RootTree::GroupActions as u8, 3),
    (RootTree::Misc as u8, 3),
    (RootTree::Versions as u8, 3),
    (RootTree::SavedBlockTransactions as u8, 4),
    (RootTree::ShieldedBalances as u8, 4),
    (RootTree::ContractGroups as u8, 4),
];

/// The deepest level of the root tree a root key `operations` write under sits on: the key
/// opening an operation's path, or the key of an operation at the root itself.
fn deepest_root_key_level<'a>(
    operations: impl IntoIterator<Item = &'a LowLevelDriveOperation>,
) -> Option<u32> {
    operations
        .into_iter()
        .filter_map(|operation| match operation {
            LowLevelDriveOperation::GroveOperation(operation)
            | LowLevelDriveOperation::EphemeralGroveOperation(operation, _) => Some(operation),
            _ => None,
        })
        .filter_map(|operation| match operation.path.0.first() {
            Some(first) => Some(first),
            None => operation.key.as_ref(),
        })
        .filter_map(|root_key| match root_key {
            KnownKey(key) => match key.as_slice() {
                [key] => ROOT_KEY_LEVELS
                    .iter()
                    .find(|(root_key, _)| root_key == key)
                    .map(|(_, level)| *level),
                _ => None,
            },
            _ => None,
        })
        .max()
}

impl Drive {
    /// Generation 2 (protocol version 15): generation 1, with a resolved estimate. GroveDB prices
    /// every operation at a layer's path with one description, and in generation 1 the last write
    /// to describe a layer sets it, whether that write is another operation of the batch or a
    /// nested estimator of the same operation: an identity contract nonce update (the root at
    /// level 1) built after a prefunded specialized balance write (the root at level 3) lowered
    /// the batch's estimate of the root, and a token mint describes the root at level 3 for its
    /// supply and then at level 2 for its balance. The contract fee pot estimator writes the root
    /// (at level 3) only when nothing described it, so an action fee's pot write, which comes
    /// after the transition's own operations, was priced at the root its identity balance write
    /// described (level 1).
    ///
    /// Here, once the whole batch is lowered, the estimate is resolved
    /// ([`EstimatedLayers::resolve`]): each layer is described by the costliest of every
    /// description its writes gave it, as `costliest_layer` picks it. The root is also kept at the
    /// level of the deepest root key the batch writes under ([`ROOT_KEY_LEVELS`]), as some root
    /// descriptions name a shallower one (the credit shielded pool's, at level 3, for
    /// `ShieldedBalances` at level 4). The estimate does not depend on the order of the batch's operations, and no
    /// write is priced at a shallower depth than its own description. Applying a batch is
    /// generation 1's, except that the batch creates a hash's tree under the non-unique key hashes
    /// tree once where several of its identity operations each queue it
    /// (`retain_one_insert_per_non_unique_key_hash_tree`).
    #[inline(always)]
    pub(crate) fn apply_drive_operations_v2(
        &self,
        operations: Vec<DriveOperation>,
        apply: bool,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        DriveOperation::refuse_repeated_token_balance_writes(&operations)?;
        self.refuse_repeated_counter_moves(&operations, block_info, transaction, platform_version)?;
        let mut operations = DriveOperation::merge_balance_writes(operations)?;
        let mut processing_pool_credits: Credits = 0;
        for operation in operations.extract_if(.., |operation| {
            matches!(
                operation,
                DriveOperation::SystemOperation(
                    SystemOperationType::AddToCurrentEpochProcessingPool { .. }
                )
            )
        }) {
            if let DriveOperation::SystemOperation(
                SystemOperationType::AddToCurrentEpochProcessingPool { amount },
            ) = operation
            {
                processing_pool_credits =
                    processing_pool_credits
                        .checked_add(amount)
                        .ok_or(Error::Fee(FeeError::Overflow(
                            "overflow when accumulating processing pool credits",
                        )))?;
            }
        }
        if operations.is_empty() && (!apply || processing_pool_credits == 0) {
            return Ok(FeeResult::default());
        }
        let forfeits_storage_refunds = operations
            .iter()
            .any(DriveOperation::forfeits_storage_refunds);
        let owner_handover =
            DriveOperation::owner_handover(&operations, self, transaction, platform_version)?;
        // The document operations of a moderator's deletion go in a batch of their own only
        // when something else in the batch may free bytes someone is owed.
        let separates_forfeited_operations = forfeits_storage_refunds
            && operations
                .iter()
                .any(DriveOperation::refunds_moderation_storage);
        // With no caller transaction, TTL preparation (direct drainage
        // writes), conversion reads, and the batch apply would each commit
        // on their own, so a conversion error after preparation would leave
        // drained buckets committed without the write. Span all of it with
        // one owned transaction and commit only once the batch applied.
        let caller_transaction = transaction;
        let owned_transaction =
            (apply && transaction.is_none()).then(|| self.grove.start_transaction());
        let transaction = owned_transaction.as_ref().or(caller_transaction);
        if apply {
            self.prepare_drive_operations_time_range_ttl(
                &operations,
                block_info,
                transaction,
                platform_version,
            )?;
        }
        let mut low_level_operations = vec![];
        let mut estimated_costs_only_with_layer_info = (!apply).then(EstimatedLayers::new);

        // The document operations of a moderator's deletion, whose removals refund nobody
        let mut forfeited_low_level_operations = vec![];

        let mut finalize_tasks: Vec<DriveOperationFinalizeTask> = Vec::new();

        for drive_op in operations {
            if let Some(tasks) = drive_op.finalization_tasks(platform_version)? {
                finalize_tasks.extend(tasks);
            }

            let forfeited = separates_forfeited_operations
                && matches!(drive_op, DriveOperation::DocumentOperation(_));
            let mut converted = drive_op.into_low_level_drive_operations_after_ttl_drain(
                self,
                &mut estimated_costs_only_with_layer_info,
                Some(&mut low_level_operations),
                block_info,
                transaction,
                platform_version,
            )?;
            if forfeited {
                forfeited_low_level_operations.append(&mut converted);
            } else {
                low_level_operations.append(&mut converted);
            }
        }

        // A conversion that left no estimate behind would have the batch applied instead of
        // estimated, so it is refused.
        if !apply && estimated_costs_only_with_layer_info.is_none() {
            return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                "an estimated operation leaves the estimate's layer descriptions behind",
            )));
        }
        if let Some(estimated_costs_only_with_layer_info) =
            estimated_costs_only_with_layer_info.as_mut()
        {
            if let Some(level) = deepest_root_key_level(
                low_level_operations
                    .iter()
                    .chain(forfeited_low_level_operations.iter()),
            ) {
                estimated_costs_only_with_layer_info
                    .keep_at_level(&KeyInfoPath::from_known_path([]), level);
            }
        }
        let estimated_costs_only_with_layer_info = estimated_costs_only_with_layer_info
            .map(|layers| layers.resolve(platform_version))
            .transpose()?;

        retain_one_insert_per_non_unique_key_hash_tree(&mut low_level_operations);

        let repaid_identity_debt =
            LowLevelDriveOperation::take_repaid_identity_debt(&mut low_level_operations)?;

        let mut cost_operations = vec![];

        let forfeited_estimated_costs_only_with_layer_info =
            if forfeited_low_level_operations.is_empty() {
                None
            } else {
                Some(estimated_costs_only_with_layer_info.clone())
            };
        self.apply_batch_low_level_drive_operations_with_owner_handover(
            estimated_costs_only_with_layer_info,
            transaction,
            low_level_operations,
            owner_handover,
            &mut cost_operations,
            &platform_version.drive,
        )?;
        if let Some(estimated_costs_only_with_layer_info) =
            forfeited_estimated_costs_only_with_layer_info
        {
            let mut forfeited_cost_operations = vec![];
            self.apply_batch_low_level_drive_operations(
                estimated_costs_only_with_layer_info,
                transaction,
                forfeited_low_level_operations,
                &mut forfeited_cost_operations,
                &platform_version.drive,
            )?;
            super::v1::forfeit_storage_refunds(&mut forfeited_cost_operations);
            cost_operations.append(&mut forfeited_cost_operations);
        } else if forfeits_storage_refunds {
            // One batch, in which only the document operations free bytes: it forfeits whole.
            super::v1::forfeit_storage_refunds(&mut cost_operations);
        }
        self.apply_repaid_identity_debt_to_processing_pool(
            repaid_identity_debt,
            &block_info.epoch,
            transaction,
            platform_version,
        )?;
        // Read the pool after ordinary writes and debt repayment so neither can overwrite
        // the returned allocation. This transfer shares their transaction and is not billed.
        if apply && processing_pool_credits > 0 {
            let pool_operation = self.add_epoch_processing_credits_for_distribution_operation(
                &block_info.epoch,
                processing_pool_credits,
                transaction,
                platform_version,
            )?;
            self.apply_batch_low_level_drive_operations(
                None,
                transaction,
                vec![pool_operation],
                &mut vec![],
                &platform_version.drive,
            )?;
        }
        if let Some(owned_transaction) = owned_transaction {
            self.commit_transaction(owned_transaction, &platform_version.drive)?;
        }

        // Execute drive operation callbacks after updating state. Nothing was written when
        // only estimating, so there is nothing to finalize. The tasks read through the
        // caller's transaction; an owned one was committed just above, and `caller_transaction`
        // is `None` exactly then, so they read committed state.
        if apply {
            for task in finalize_tasks {
                task.execute(self, caller_transaction, platform_version)?;
            }
        }

        self.calculate_fee(
            None,
            Some(cost_operations),
            &block_info.epoch,
            platform_version,
        )
    }
}

/// Drops an insert creating a hash's tree under the non-unique key hashes tree that repeats the
/// last operation kept at its key, and keeps every other operation.
///
/// Each identity operation is lowered on its own, against stored state. Several identities adding
/// a key of one hash no identity held before, in one batch (masternodes whose operators share a
/// payout address, say), therefore each queue the same tree, beside their own entries under it.
/// One insert creates it; a batch checked for consistency refuses the repeats. A write to the key
/// between two such inserts keeps both, so the batch ends as it would with every repeat applied.
fn retain_one_insert_per_non_unique_key_hash_tree(operations: &mut Vec<LowLevelDriveOperation>) {
    let hashes_tree_path =
        KeyInfoPath::from_known_owned_path(non_unique_key_hashes_tree_path_vec());
    let mut last_kept_at_key = HashMap::new();
    operations.retain(|operation| match operation {
        LowLevelDriveOperation::GroveOperation(grove_operation)
            if grove_operation.path == hashes_tree_path =>
        {
            let creates_a_tree = matches!(
                &grove_operation.op,
                GroveOp::InsertOrReplace { element }
                    | GroveOp::InsertOrReplaceDontCheckForBackwardsReferences { element }
                    if matches!(element, Element::Tree(None, _))
            );
            let repeat = creates_a_tree
                && last_kept_at_key.get(&grove_operation.key) == Some(grove_operation);
            if !repeat {
                last_kept_at_key.insert(grove_operation.key.clone(), grove_operation.clone());
            }
            !repeat
        }
        _ => true,
    });
}

#[cfg(test)]
mod tests {
    use super::super::tests::{deep, estimate, mint, shallow, system_credits};
    use super::{
        deepest_root_key_level, retain_one_insert_per_non_unique_key_hash_tree, ROOT_KEY_LEVELS,
    };
    use crate::drive::{non_unique_key_hashes_tree_path_vec, Drive};
    use crate::fees::op::LowLevelDriveOperation;
    use crate::structure::export::ShapeNode;
    use crate::structure::shape::shape_at;
    use crate::util::batch::DriveOperation;
    use crate::util::estimated_layers::EstimatedLayers;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::version::PlatformVersion;
    use grovedb::batch::{KeyInfoPath, QualifiedGroveDbOp};
    use grovedb::Element;

    /// The root layer a single operation's estimate is priced with, lowered into an estimate and
    /// resolved as generation 2 resolves a batch's.
    fn root_level(drive: &Drive, operation: DriveOperation<'static>) -> u32 {
        let platform_version = PlatformVersion::latest();
        let mut estimate = Some(EstimatedLayers::new());
        operation
            .into_low_level_drive_operations_after_ttl_drain(
                drive,
                &mut estimate,
                None,
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("expected to lower the operation");
        estimate
            .expect("expected the estimate")
            .resolve(platform_version)
            .expect("expected to resolve the estimate")
            .get(&KeyInfoPath::from_known_path([]))
            .expect("expected the root to be described")
            .estimated_layer_count
            .estimate_levels()
    }

    /// One token mint describes the root twice: its supply estimator at level 3, then its
    /// balance estimator at level 2. The resolved estimate prices the mint's root at the
    /// supply's level 3.
    #[test]
    fn should_price_a_composite_operation_by_every_description_of_its_writes() {
        let drive = setup_drive_with_initial_state_structure(Some(PlatformVersion::latest()));
        assert_eq!(root_level(&drive, mint()), 3);
    }

    /// A token mint (whose supply describes the root at depth 3) and a prefunded balance write
    /// (the root at depth 3 too, with other key sizes and sum trees): the batch's estimate keeps
    /// the nodes GroveDB prices dearer, whichever comes first.
    #[test]
    fn should_estimate_two_descriptions_of_one_depth_alike_in_either_order() {
        let latest = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(latest));
        assert_eq!(
            estimate(&drive, vec![mint(), deep()], latest).expect("expected an estimate"),
            estimate(&drive, vec![deep(), mint()], latest).expect("expected an estimate")
        );
    }

    /// A system credits update and a token mint both describe `Misc`, the mint as holding the
    /// token supplies tree, whose new root key GroveDB prices with the subtree sizes: the batch
    /// is estimated alike whichever comes first.
    #[test]
    fn should_estimate_a_layer_holding_items_and_subtrees_in_either_order() {
        let latest = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(latest));
        assert_eq!(
            estimate(&drive, vec![system_credits(), mint()], latest).expect("expected an estimate"),
            estimate(&drive, vec![mint(), system_credits()], latest).expect("expected an estimate")
        );
    }

    /// A batch's estimate does not depend on the order of its operations: built either way, the
    /// shallow and the deep write are estimated alike, at the deeper root.
    #[test]
    fn should_estimate_a_batch_alike_in_either_order() {
        let latest = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(latest));
        assert_eq!(
            estimate(&drive, vec![shallow(), deep()], latest).expect("expected an estimate"),
            estimate(&drive, vec![deep(), shallow()], latest).expect("expected an estimate")
        );
    }

    /// The levels are those of the root a genesis at protocol version 15 builds, every root key
    /// included. They are protocol version 15's consensus data: a later protocol version that
    /// adds a root tree leaves this table and this test as they are.
    #[test]
    fn should_take_root_levels_from_protocol_version_15s_root_shape() {
        fn walk(node: &ShapeNode, level: u32, levels: &mut Vec<(u8, u32)>) {
            let [key] = node.key.as_slice() else {
                panic!("expected a one-byte root key, got {:?}", node.key);
            };
            levels.push((*key, level));
            for child in [&node.left, &node.right].into_iter().flatten() {
                walk(child, level + 1, levels);
            }
        }
        let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let root = shape_at(&drive, &[], platform_version).expect("expected the root's shape");
        let mut built = vec![];
        walk(&root, 0, &mut built);
        built.sort_unstable();
        let mut levels = ROOT_KEY_LEVELS.to_vec();
        levels.sort_unstable();
        assert_eq!(levels, built);
    }

    /// The deepest root key a batch writes under: the key opening an operation's path, or the
    /// key of an operation at the root itself; a path under an unknown key counts for nothing.
    #[test]
    fn should_find_the_deepest_root_key_the_operations_write_under() {
        let at = |path: Vec<Vec<u8>>, key: Vec<u8>| {
            LowLevelDriveOperation::insert_for_known_path_key_element(
                path,
                key,
                Element::new_item(vec![1]),
            )
        };
        let documents = at(vec![vec![64], vec![1]], vec![2]);
        let shielded = at(vec![vec![52], vec![1]], vec![2]);
        let root_misc = at(vec![], vec![104]);
        assert_eq!(deepest_root_key_level([&documents]), Some(0));
        assert_eq!(deepest_root_key_level([&root_misc]), Some(3));
        assert_eq!(
            deepest_root_key_level([&documents, &shielded, &root_misc]),
            Some(4)
        );
        assert_eq!(deepest_root_key_level([&at(vec![vec![7]], vec![1])]), None);
        assert_eq!(deepest_root_key_level([]), None);
    }

    /// Under the non-unique key hashes tree, a hash's tree that several identity operations of a
    /// batch each create is created once. Every other operation there is kept, so a write between
    /// two creations of a tree, or after one, keeps its place, and the batch ends as it would
    /// have without the repeats.
    #[test]
    fn should_drop_only_a_repeated_creation_of_a_non_unique_key_hash_tree() {
        let create = |hash: u8| {
            LowLevelDriveOperation::for_known_path_key_empty_tree(
                non_unique_key_hashes_tree_path_vec(),
                vec![hash; 20],
                None,
            )
        };
        let delete = |hash: u8| {
            LowLevelDriveOperation::GroveOperation(QualifiedGroveDbOp::delete_op(
                non_unique_key_hashes_tree_path_vec(),
                vec![hash; 20],
            ))
        };
        let retained = |mut operations: Vec<LowLevelDriveOperation>| {
            retain_one_insert_per_non_unique_key_hash_tree(&mut operations);
            operations
        };

        assert_eq!(
            retained(vec![create(1), create(2), create(1), create(1), create(2)]),
            vec![create(1), create(2)]
        );
        assert_eq!(
            retained(vec![delete(1), create(1), delete(1)]),
            vec![delete(1), create(1), delete(1)]
        );
        assert_eq!(
            retained(vec![create(1), delete(1), create(1)]),
            vec![create(1), delete(1), create(1)]
        );
    }

    /// `lower_document_operation` 1 (protocol version 16): every document operation of a batch
    /// is built against the batch's earlier operations.
    mod batch_document_writes {
        use crate::drive::{Drive, RootTree};
        use crate::util::batch::{DocumentOperationType, DriveOperation};
        use crate::util::object_size_info::DocumentInfo::DocumentRefInfo;
        use crate::util::object_size_info::{
            DataContractInfo, DocumentAndContractInfo, DocumentTypeInfo, OwnedDocumentInfo,
        };
        use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
        use crate::util::test_helpers::subtree_paths;
        use dpp::block::block_info::BlockInfo;
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contract::DataContract;
        use dpp::document::Document;
        use dpp::identifier::Identifier;
        use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
        use dpp::tokens::token_order::TokenOrder;
        use dpp::tokens::token_order_side::TokenOrderSide;
        use dpp::version::PlatformVersion;
        use std::collections::BTreeSet;

        const OWNER: [u8; 32] = [7; 32];

        fn market() -> (Drive, DataContract) {
            let platform_version = PlatformVersion::latest();
            let drive = setup_drive_with_initial_state_structure(Some(platform_version));
            let contract =
                load_system_data_contract(SystemDataContract::TokenMarket, platform_version)
                    .expect("expected the token market contract");
            drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    None,
                    None,
                    platform_version,
                )
                .expect("expected to store the token market contract");
            (drive, contract)
        }

        /// An `ask` of `OWNER` for 10 of `token` at price 100 and decimals 8, as a placement
        /// stores it.
        fn ask(id: u8, token: u8) -> Document {
            TokenOrder {
                id: Identifier::from([id; 32]),
                side: TokenOrderSide::Ask,
                maker_id: Identifier::from(OWNER),
                token_id: Identifier::from([token; 32]),
                price: 100,
                amount: 10,
                remaining: 10,
                escrow: 0,
                decimals: 8,
            }
            .new_document(&BlockInfo {
                time_ms: 1_000,
                ..BlockInfo::default()
            })
            .expect("expected the ask document")
        }

        fn store(drive: &Drive, contract: &DataContract, document: &Document) {
            let platform_version = PlatformVersion::latest();
            drive
                .add_document_for_contract(
                    DocumentAndContractInfo {
                        owned_document_info: OwnedDocumentInfo {
                            document_info: DocumentRefInfo((document, None)),
                            owner_id: Some(OWNER),
                        },
                        contract,
                        document_type: contract
                            .document_type_for_name("ask")
                            .expect("expected the ask type"),
                    },
                    false,
                    BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to store the ask");
        }

        fn delete(contract: &DataContract, id: u8) -> DriveOperation<'static> {
            DriveOperation::DocumentOperation(DocumentOperationType::DeleteDocument {
                document_id: Identifier::from([id; 32]),
                deleter_id: None,
                contract_info: DataContractInfo::OwnedDataContract(contract.clone()),
                document_type_info: DocumentTypeInfo::DocumentTypeNameAsStr("ask"),
            })
        }

        fn apply(drive: &Drive, operations: Vec<DriveOperation>) {
            drive
                .apply_drive_operations(
                    operations,
                    true,
                    &BlockInfo::default(),
                    None,
                    PlatformVersion::latest(),
                )
                .expect("expected the batch to apply");
        }

        /// Every tree and item under the `ask` document type, by path.
        fn ask_trees(drive: &Drive) -> BTreeSet<Vec<Vec<u8>>> {
            subtree_paths(
                drive,
                vec![
                    vec![RootTree::DataContractDocuments as u8],
                    SystemDataContract::TokenMarket.id().to_vec(),
                    vec![1u8],
                    b"ask".to_vec(),
                ],
                PlatformVersion::latest(),
            )
        }

        /// One owner's asks of two tokens share the owner's `byOwner` bucket. Deleted by two
        /// operations of one batch, each built against the other, the bucket is removed: the
        /// `ask` trees left are those deleting the two in two batches leaves.
        #[test]
        fn should_remove_a_tree_two_operations_of_one_batch_empty_together() {
            let (drive, contract) = market();
            store(&drive, &contract, &ask(1, 0xA1));
            store(&drive, &contract, &ask(2, 0xA2));
            let with_asks = ask_trees(&drive);
            apply(&drive, vec![delete(&contract, 1), delete(&contract, 2)]);

            let (separately, contract) = market();
            store(&separately, &contract, &ask(1, 0xA1));
            store(&separately, &contract, &ask(2, 0xA2));
            apply(&separately, vec![delete(&contract, 1)]);
            apply(&separately, vec![delete(&contract, 2)]);

            let left = ask_trees(&drive);
            assert_eq!(left, ask_trees(&separately));
            assert!(left.len() < with_asks.len());
            assert!(
                !left
                    .iter()
                    .any(|path| path.iter().any(|key| key.as_slice() == OWNER.as_slice())),
                "no tree keyed by the owner stays"
            );
        }

        /// The deletions of `should_remove_a_tree_two_operations_of_one_batch_empty_together`
        /// through the converter that returns a batch instead of applying it
        /// (`convert_drive_operations_to_grove_operations` 2 with `lower_document_operation` 1, protocol version 16): applied, its
        /// batch leaves the trees deleting the two in two batches leaves. It sits here, beside
        /// the helpers it shares.
        #[test]
        fn should_remove_a_shared_tree_through_the_raw_converter() {
            let platform_version = PlatformVersion::latest();
            let (drive, contract) = market();
            store(&drive, &contract, &ask(1, 0xA1));
            store(&drive, &contract, &ask(2, 0xA2));
            let transaction = drive.grove.start_transaction();
            let batch = drive
                .convert_drive_operations_to_grove_operations(
                    vec![delete(&contract, 1), delete(&contract, 2)],
                    &BlockInfo::default(),
                    Some(&transaction),
                    platform_version,
                )
                .expect("expected the conversion");
            drive
                .grove_apply_batch(batch, false, Some(&transaction), &platform_version.drive)
                .expect("expected the batch to apply");
            drive
                .commit_transaction(transaction, &platform_version.drive)
                .expect("expected to commit");

            let (separately, contract) = market();
            store(&separately, &contract, &ask(1, 0xA1));
            store(&separately, &contract, &ask(2, 0xA2));
            apply(&separately, vec![delete(&contract, 1)]);
            apply(&separately, vec![delete(&contract, 2)]);

            let left = ask_trees(&drive);
            assert_eq!(left, ask_trees(&separately));
            assert!(
                !left
                    .iter()
                    .any(|path| path.iter().any(|key| key.as_slice() == OWNER.as_slice())),
                "no tree keyed by the owner stays"
            );
        }

        /// A deletion that empties a bucket and an insert into the same bucket in one batch: the
        /// insert cancels the removal, and the `ask` trees are those of the new ask alone.
        #[test]
        fn should_insert_into_a_tree_an_earlier_deletion_of_the_batch_empties() {
            let (drive, contract) = market();
            store(&drive, &contract, &ask(1, 0xA1));
            let replacement = ask(2, 0xA1);
            apply(
                &drive,
                vec![
                    delete(&contract, 1),
                    DriveOperation::DocumentOperation(DocumentOperationType::AddDocument {
                        owned_document_info: OwnedDocumentInfo {
                            document_info: DocumentRefInfo((&replacement, None)),
                            owner_id: Some(OWNER),
                        },
                        contract_info: DataContractInfo::OwnedDataContract(contract.clone()),
                        document_type_info: DocumentTypeInfo::DocumentTypeNameAsStr("ask"),
                        override_document: false,
                    }),
                ],
            );

            let (only_replacement, contract) = market();
            store(&only_replacement, &contract, &replacement);
            assert_eq!(ask_trees(&drive), ask_trees(&only_replacement));
        }
    }
}
