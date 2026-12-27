use crate::version::drive_versions::drive_address_funds_method_versions::v2::DRIVE_ADDRESS_FUNDS_METHOD_VERSIONS_V2;
use crate::version::drive_versions::drive_contract_group_method_versions::v1::DRIVE_CONTRACT_GROUP_METHOD_VERSIONS_V1;
use crate::version::drive_versions::drive_contract_method_versions::v4::DRIVE_CONTRACT_METHOD_VERSIONS_V4;
use crate::version::drive_versions::drive_credit_pool_method_versions::v1::CREDIT_POOL_METHOD_VERSIONS_V1;
use crate::version::drive_versions::drive_document_method_versions::v4::DRIVE_DOCUMENT_METHOD_VERSIONS_V4;
use crate::version::drive_versions::drive_group_method_versions::v1::DRIVE_GROUP_METHOD_VERSIONS_V1;
use crate::version::drive_versions::drive_group_method_versions::DriveShieldedMethodVersions;
use crate::version::drive_versions::drive_grove_method_versions::v1::DRIVE_GROVE_METHOD_VERSIONS_V1;
use crate::version::drive_versions::drive_identity_method_versions::v2::DRIVE_IDENTITY_METHOD_VERSIONS_V2;
use crate::version::drive_versions::drive_state_transition_method_versions::v4::DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V4;
use crate::version::drive_versions::drive_structure_version::v1::DRIVE_STRUCTURE_V1;
use crate::version::drive_versions::drive_token_method_versions::v2::DRIVE_TOKEN_METHOD_VERSIONS_V2;
use crate::version::drive_versions::drive_verify_method_versions::v3::DRIVE_VERIFY_METHOD_VERSIONS_V3;
use crate::version::drive_versions::drive_vote_method_versions::v3::DRIVE_VOTE_METHOD_VERSIONS_V3;
use crate::version::drive_versions::{
    DriveAssetLockMethodVersions, DriveBalancesMethodVersions, DriveBatchOperationsMethodVersion,
    DriveEstimatedCostsMethodVersions, DriveFeesMethodVersions, DriveFetchMethodVersions,
    DriveInitializationMethodVersions, DriveMethodVersions, DriveOperationsMethodVersion,
    DrivePlatformStateMethodVersions, DrivePlatformSystemMethodVersions,
    DrivePrefundedSpecializedMethodVersions, DriveProtocolUpgradeVersions,
    DriveProveMethodVersions, DriveSavedBlockTransactionsMethodVersions,
    DriveSystemEstimationCostsMethodVersions, DriveVersion,
};
use grovedb_version::version::v4::GROVE_V4;

/// Drive version 9.
/// Introduced in protocol v14, carrying both of v14's drive-side changes:
///
/// * **Shared-prefix aggregate index fix** —
///   `DRIVE_DOCUMENT_METHOD_VERSIONS_V4` bumps the four index walkers to v2
///   (and the document update walker to v1) so contracts that pair an
///   aggregating (countable / summable) index with a compound index sharing
///   its leading property can insert, update, and delete documents.
/// * **Contract-level ranked aggregates** — the same V4 table adds the
///   `detect_ranked_mode` routing slot, `grove_methods.batch` gains the
///   three indexed-tree creation slots, and `methods.verify` gains
///   `document_ranked.verify_ranked_top_k_proof`. All are 0 at
///   introduction; the ranked grammar itself is gated one layer up by
///   `CONTRACT_VERSIONS_V6`'s meta schema v3.
/// * **Contest restart over orphaned vote trees** — the same V4 table bumps
///   `insert_contested.add_contested_vote_subtree_for_non_identities_operations`
///   to 1 so a new contest recreates the abstain or lock vote tree over the
///   storage an earlier poll's cleanup left behind (it only removed the
///   trees that received votes) instead of failing with
///   `CorruptedContractIndexes`.
/// * **Contract groups** — `create_initial_state_structure` 4 creates the
///   `ContractGroups` root tree (key 68) with its groups and members subtrees;
///   `DRIVE_CONTRACT_GROUP_METHOD_VERSIONS_V1` carries the insert, fetch, prove
///   and estimation slots; `DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V4` moves
///   the contract create converter to 1 so a version 1 create transition also
///   emits the group registration and membership operations.
/// * **Tokens sharing a pre-programmed release time**:
///   `DRIVE_TOKEN_METHOD_VERSIONS_V2` bumps `add_pre_programmed_distributions`
///   to 1 so a contract whose tokens release at the same time queues the
///   shared release-time tree once. v0 queued it once per token in one batch,
///   which a node verifying batch consistency refuses as an internal error.
/// * **Moderation election windows**: the same V4 table adds
///   `insert_contested.fetch_charter_election_windows` (`None` before), so
///   an `electedCharter` contest runs on the join and vote windows of its
///   target contract instead of the generic ones.
/// * **End-date cleanup of ended vote polls**: `DRIVE_VOTE_METHOD_VERSIONS_V3`
///   bumps `cleanup.remove_contested_resource_vote_poll_end_date_query_operations`
///   to 2, so the cleanup removes an end date only once none of its polls
///   remain.
/// * **summableOffCountIndex counter batches**: `apply_drive_operations` 1
///   and `convert_drive_operations_to_grove_operations` 1 refuse a batch
///   moving one document type's summableOffCountIndex counters for more than
///   one document; convert 1 then converts as 0 does.
/// * **Non-unique key lookups with two proofs**: the identity prove table has
///   `prove_full_identity_by_non_unique_public_key_hash_two_proofs` and the
///   identity verify table `verify_full_identity_by_non_unique_public_key_hash_two_proofs`,
///   the separate index and identity proofs answering a
///   `getIdentityByNonUniquePublicKeyHash` V0 request. Both are 0 here and in
///   every earlier drive version, so they are no difference from V8.
///
/// Everything else matches `DRIVE_VERSION_V8`.
pub const DRIVE_VERSION_V9: DriveVersion = DriveVersion {
    structure: DRIVE_STRUCTURE_V1,
    methods: DriveMethodVersions {
        initialization: DriveInitializationMethodVersions {
            create_initial_state_structure: 4, // changed in v9: adds the ContractGroups root tree with its groups and members subtrees (v3 added the shielded pool trees)
        },
        credit_pools: CREDIT_POOL_METHOD_VERSIONS_V1,
        protocol_upgrade: DriveProtocolUpgradeVersions {
            clear_version_information: 0,
            fetch_versions_with_counter: 0,
            fetch_proved_versions_with_counter: 0,
            fetch_validator_version_votes: 0,
            fetch_proved_validator_version_votes: 0,
            remove_validators_proposed_app_versions: 0,
            update_validator_proposed_app_version: 0,
        },
        prove: DriveProveMethodVersions {
            prove_elements: 0,
            prove_multiple_state_transition_results: 0,
            prove_state_transition: 1, // changed in v9: a document batch proof carries the owner's balance (verify v1)
            prove_batch_state_transition: None,
        },
        balances: DriveBalancesMethodVersions {
            prove_total_credits_in_platform: 0,
            add_to_system_credits: 0,
            add_to_system_credits_operations: 0,
            remove_from_system_credits: 0,
            remove_from_system_credits_operations: 0,
            calculate_total_credits_balance: 2, // ShieldedBalances root tree adds a fifth term to the equation
            fetch_total_system_credits: 0,
        },
        document: DRIVE_DOCUMENT_METHOD_VERSIONS_V4, // changed in v9: v2 index walkers + v1 update walker (shared-prefix aggregate indexes become insertable) and the detect_ranked_mode slot
        vote: DRIVE_VOTE_METHOD_VERSIONS_V3, // changed in v9: the end-date cleanup of ended contested vote polls removes an end date only once none of its polls remain
        contract: DRIVE_CONTRACT_METHOD_VERSIONS_V4, // changed in v9: add_contract_to_storage v1 writes the contract version item beside the contract; update_contract v2 creates the distribution storage and mints the base supply of tokens added by an update
        fees: DriveFeesMethodVersions { calculate_fee: 0 },
        estimated_costs: DriveEstimatedCostsMethodVersions {
            add_estimation_costs_for_levels_up_to_contract: 0,
            add_estimation_costs_for_levels_up_to_contract_document_type_excluded: 0,
            add_estimation_costs_for_contested_document_tree_levels_up_to_contract: 0,
            add_estimation_costs_for_contested_document_tree_levels_up_to_contract_document_type_excluded: 0,
        },
        asset_lock: DriveAssetLockMethodVersions {
            add_asset_lock_outpoint: 0,
            add_estimation_costs_for_adding_asset_lock: 0,
            fetch_asset_lock_outpoint_info: 0,
            prove_asset_lock_outpoint_info: 0,
        },
        verify: DRIVE_VERIFY_METHOD_VERSIONS_V3, // changed in v9: a document batch proof carries the owner's balance (verify state transition v1); the six range-total verifiers 1 (a proof that the range holds nothing verifies to zero) and the composite documents verifier 1 (sum-bearing items are documents)
        identity: DRIVE_IDENTITY_METHOD_VERSIONS_V2, // changed in v9: v1 withdrawal-by-transaction-index query builder (structural, identical lowering)
        token: DRIVE_TOKEN_METHOD_VERSIONS_V2, // changed in v9: add_pre_programmed_distributions v1 queues the release-time tree shared by a contract's tokens once; evonode_participation_rewards v1 pays an evonode's claim only through the epochs it read
        platform_system: DrivePlatformSystemMethodVersions {
            estimation_costs: DriveSystemEstimationCostsMethodVersions {
                for_total_system_credits_update: 0,
            },
            fetch_core_fork_activation_height: None,
            store_core_fork_activation_height: None,
            fetch_block_schedule: None,
            store_block_schedule: None,
            fetch_validator_terms: None,
            store_validator_terms: None,
            fetch_block_marks: None,
            store_block_marks: None,
            store_pending_random_requests: None,
            fetch_pending_random_requests: None,
            delete_pending_random_requests: None,
        },
        operations: DriveOperationsMethodVersion {
            rollback_transaction: 0,
            drop_cache: 0,
            commit_transaction: 0,
            apply_partial_batch_low_level_drive_operations: 0,
            apply_partial_batch_grovedb_operations: 0,
            apply_batch_low_level_drive_operations: 1, // changed: coalesces bound current-key alias writes per batch
            apply_batch_grovedb_operations: 0,
        },
        state_transitions: DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V4, // changed: document_from_action generation 1 stamps built documents with the contract version (create assigns, replace re-assigns; paired with document serialization format 3)
        batch_operations: DriveBatchOperationsMethodVersion {
            convert_drive_operations_to_grove_operations: 1, // changed: refuses a batch moving one document type's summableOffCountIndex counters for more than one document
            apply_drive_operations: 1, // changed: a batch carrying a storage refund forfeiture (a moderator's document deletion) refunds nobody; every write of one identity balance, fee pot or prefunded specialized balance in a batch is merged into one, a batch writing one token balance or supply twice is refused, a batch moving one document type's summableOffCountIndex counters for more than one document is refused, and repaid identity debt and returned missing-proposer allocations go to the applying block's processing fee pool after ordinary writes in the same transaction, unbilled
        },
        platform_state: DrivePlatformStateMethodVersions {
            fetch_platform_state_bytes: 0,
            store_platform_state_bytes: 0,
            fetch_platform_state_recent_bytes: 0,
            store_platform_state_recent_bytes: 0,
            fetch_platform_state_entries_bytes: 0,
            store_platform_state_entry_bytes: 0,
            delete_platform_state_entry: 0,
            store_consensus_params_bytes: 0,
            fetch_consensus_params_bytes: 0,
        },
        fetch: DriveFetchMethodVersions { fetch_elements: 0 },
        prefunded_specialized_balances: DrivePrefundedSpecializedMethodVersions {
            fetch_single: 0,
            prove_single: 0,
            add_prefunded_specialized_balance: 0,
            add_prefunded_specialized_balance_operations: 1,
            deduct_from_prefunded_specialized_balance: 1,
            deduct_from_prefunded_specialized_balance_operations: 0,
            estimated_cost_for_prefunded_specialized_balance_update: 1, // changed: the prefunded balances layer holds three trees, the voting balances and the two contract fee pot trees
            empty_prefunded_specialized_balance: 0,
        },
        group: DRIVE_GROUP_METHOD_VERSIONS_V1,
        contract_group: DRIVE_CONTRACT_GROUP_METHOD_VERSIONS_V1,
        address_funds: DRIVE_ADDRESS_FUNDS_METHOD_VERSIONS_V2,
        shielded: DriveShieldedMethodVersions {
            insert_note: 0,
            insert_nullifiers: 0,
            update_total_balance: 0,
            record_anchor_if_changed: 0,
            prune_anchors: 0,
            has_anchor: 0,
            has_nullifier: 0,
            read_total_balance: 0,
            notes_count: 0,
            read_latest_recorded_anchor: 0,
            read_anchors: 0,
            read_encrypted_notes: 0,
            prove_notes_count: 0,
            prove_pool_state: 0,
            prove_nullifiers: 0,
            prove_anchors: 0,
            prove_latest_recorded_anchor: 0,
            prove_encrypted_notes: 0,
        },
        saved_block_transactions: DriveSavedBlockTransactionsMethodVersions {
            store_address_balances: 0,
            fetch_address_balances: 0,
            prove_compacted_address_balance_changes: 1,
            compact_address_balances: 0,
            cleanup_expired_address_balances: 0,
            max_blocks_before_compaction: 64,
            max_addresses_before_compaction: 2048,
        },
    },
    grove_methods: DRIVE_GROVE_METHOD_VERSIONS_V1,
    // changed in v9: GROVE_V4 activates the indexed-tree batch cleanup
    // gates (overwrite inspection + delete-tree actual-type cleanup).
    // Indexed trees only exist from protocol v14, so activating the
    // stricter cleanup with them costs older versions nothing; staying
    // on V3 would let a batch overwrite of a ranked index orphan its
    // per-axis secondary storage.
    grove_version: GROVE_V4,
};
