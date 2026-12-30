use crate::version::consensus_versions::ConsensusVersions;
use crate::version::dpp_versions::dpp_asset_lock_versions::v1::DPP_ASSET_LOCK_VERSIONS_V1;
use crate::version::dpp_versions::dpp_contract_versions::v1::CONTRACT_VERSIONS_V1;
use crate::version::dpp_versions::dpp_costs_versions::v1::DPP_COSTS_VERSIONS_V1;
use crate::version::dpp_versions::dpp_document_versions::v1::DOCUMENT_VERSIONS_V1;
use crate::version::dpp_versions::dpp_factory_versions::v1::DPP_FACTORY_VERSIONS_V1;
use crate::version::dpp_versions::dpp_identity_versions::v1::IDENTITY_VERSIONS_V1;
use crate::version::dpp_versions::dpp_method_versions::v1::DPP_METHOD_VERSIONS_V1;
use crate::version::dpp_versions::dpp_state_transition_conversion_versions::v1::STATE_TRANSITION_CONVERSION_VERSIONS_V1;
use crate::version::dpp_versions::dpp_state_transition_method_versions::v1::STATE_TRANSITION_METHOD_VERSIONS_V1;
use crate::version::dpp_versions::dpp_state_transition_serialization_versions::v1::STATE_TRANSITION_SERIALIZATION_VERSIONS_V1;
use crate::version::dpp_versions::dpp_state_transition_versions::v1::STATE_TRANSITION_VERSIONS_V1;
use crate::version::dpp_versions::dpp_token_versions::v1::TOKEN_VERSIONS_V1;
use crate::version::dpp_versions::dpp_validation_versions::v2::DPP_VALIDATION_VERSIONS_V2;
use crate::version::dpp_versions::dpp_voting_versions::v2::VOTING_VERSION_V2;
use crate::version::dpp_versions::DPPVersion;
use crate::version::drive_abci_versions::drive_abci_checkpoint_parameters::v1::DRIVE_ABCI_CHECKPOINT_PARAMETERS_V1;
use crate::version::drive_abci_versions::drive_abci_method_versions::v1::DRIVE_ABCI_METHOD_VERSIONS_V1;
use crate::version::drive_abci_versions::drive_abci_query_versions::{
    DriveAbciDataContractQueryHelperVersions, DriveAbciDocumentQueryHelperVersions,
    DriveAbciQueryAddressFundsVersions, DriveAbciQueryContractGroupVersions,
    DriveAbciQueryContractModerationVersions, DriveAbciQueryDataContractVersions,
    DriveAbciQueryGroupVersions, DriveAbciQueryIdentityVersions,
    DriveAbciQueryPrefundedSpecializedBalancesVersions, DriveAbciQueryShieldedVersions,
    DriveAbciQuerySystemVersions, DriveAbciQueryTokenVersions, DriveAbciQueryValidatorVersions,
    DriveAbciQueryVersions, DriveAbciQueryVotingVersions,
};
use crate::version::drive_abci_versions::drive_abci_structure_versions::v1::DRIVE_ABCI_STRUCTURE_VERSIONS_V1;
use crate::version::drive_abci_versions::drive_abci_validation_versions::v1::DRIVE_ABCI_VALIDATION_VERSIONS_V1;
use crate::version::drive_abci_versions::drive_abci_withdrawal_constants::v1::DRIVE_ABCI_WITHDRAWAL_CONSTANTS_V1;
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::drive_versions::drive_address_funds_method_versions::v1::DRIVE_ADDRESS_FUNDS_METHOD_VERSIONS_V1;
use crate::version::drive_versions::drive_contract_group_method_versions::v1::DRIVE_CONTRACT_GROUP_METHOD_VERSIONS_V1;
use crate::version::drive_versions::drive_contract_method_versions::v1::DRIVE_CONTRACT_METHOD_VERSIONS_V1;
use crate::version::drive_versions::drive_credit_pool_method_versions::v1::CREDIT_POOL_METHOD_VERSIONS_V1;
use crate::version::drive_versions::drive_document_method_versions::v1::DRIVE_DOCUMENT_METHOD_VERSIONS_V1;
use crate::version::drive_versions::drive_group_method_versions::v1::DRIVE_GROUP_METHOD_VERSIONS_V1;
use crate::version::drive_versions::drive_group_method_versions::DriveShieldedMethodVersions;
use crate::version::drive_versions::drive_grove_method_versions::v1::DRIVE_GROVE_METHOD_VERSIONS_V1;
use crate::version::drive_versions::drive_identity_method_versions::v1::DRIVE_IDENTITY_METHOD_VERSIONS_V1;
use crate::version::drive_versions::drive_state_transition_method_versions::v1::DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V1;
use crate::version::drive_versions::drive_structure_version::v1::DRIVE_STRUCTURE_V1;
use crate::version::drive_versions::drive_token_method_versions::v1::DRIVE_TOKEN_METHOD_VERSIONS_V1;
use crate::version::drive_versions::drive_verify_method_versions::v1::DRIVE_VERIFY_METHOD_VERSIONS_V1;
use crate::version::drive_versions::drive_vote_method_versions::v1::DRIVE_VOTE_METHOD_VERSIONS_V1;
use crate::version::drive_versions::{
    DriveAssetLockMethodVersions, DriveBalancesMethodVersions, DriveBatchOperationsMethodVersion,
    DriveEstimatedCostsMethodVersions, DriveFeesMethodVersions, DriveFetchMethodVersions,
    DriveInitializationMethodVersions, DriveMethodVersions, DriveOperationsMethodVersion,
    DrivePlatformStateMethodVersions, DrivePlatformSystemMethodVersions,
    DrivePrefundedSpecializedMethodVersions, DriveProtocolUpgradeVersions,
    DriveProveMethodVersions, DriveSavedBlockTransactionsMethodVersions,
    DriveSystemEstimationCostsMethodVersions, DriveVersion,
};
use crate::version::fee::v1::FEE_VERSION1;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::protocol_version::{FeatureVersionBounds, PlatformVersion};
use crate::version::system_data_contract_versions::v1::SYSTEM_DATA_CONTRACT_VERSIONS_V1;
use crate::version::system_limits::{EmergencySwitchPauseTier, SystemLimits};
use grovedb_version::version::v1::GROVE_V1;

pub const TEST_PROTOCOL_VERSION_2: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 2;

pub const TEST_PLATFORM_V2: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_2,
    drive: DriveVersion {
        structure: DRIVE_STRUCTURE_V1,
        methods: DriveMethodVersions {
            initialization: DriveInitializationMethodVersions {
                create_initial_state_structure: 0,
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
                prove_state_transition: 0,
                prove_batch_state_transition: None,
            },
            balances: DriveBalancesMethodVersions {
                prove_total_credits_in_platform: 0,
                add_to_system_credits: 0,
                add_to_system_credits_operations: 0,
                remove_from_system_credits: 0,
                remove_from_system_credits_operations: 0,
                calculate_total_credits_balance: 0,
                fetch_total_system_credits: 0,
            },
            document: DRIVE_DOCUMENT_METHOD_VERSIONS_V1,
            vote: DRIVE_VOTE_METHOD_VERSIONS_V1,
            contract: DRIVE_CONTRACT_METHOD_VERSIONS_V1,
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
            verify: DRIVE_VERIFY_METHOD_VERSIONS_V1,
            identity: DRIVE_IDENTITY_METHOD_VERSIONS_V1,
            token: DRIVE_TOKEN_METHOD_VERSIONS_V1,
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
                apply_batch_low_level_drive_operations: 0,
                apply_batch_grovedb_operations: 0,
            },
            batch_operations: DriveBatchOperationsMethodVersion {
                convert_drive_operations_to_grove_operations: 0,
                apply_drive_operations: 0,
            },
            state_transitions: DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V1,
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
                add_prefunded_specialized_balance_operations: 0,
                deduct_from_prefunded_specialized_balance: 0,
                deduct_from_prefunded_specialized_balance_operations: 0,
                estimated_cost_for_prefunded_specialized_balance_update: 0,
                empty_prefunded_specialized_balance: 0,
            },
            group: DRIVE_GROUP_METHOD_VERSIONS_V1,
            contract_group: DRIVE_CONTRACT_GROUP_METHOD_VERSIONS_V1,
            address_funds: DRIVE_ADDRESS_FUNDS_METHOD_VERSIONS_V1,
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
            saved_block_transactions: DriveSavedBlockTransactionsMethodVersions { store_address_balances: 0, fetch_address_balances: 0, prove_compacted_address_balance_changes: 0, compact_address_balances: 0, cleanup_expired_address_balances: 0, max_blocks_before_compaction: 64, max_addresses_before_compaction: 2048 },
        },
        grove_methods: DRIVE_GROVE_METHOD_VERSIONS_V1,
        grove_version: GROVE_V1,
    },
    drive_abci: DriveAbciVersion {
        structs: DRIVE_ABCI_STRUCTURE_VERSIONS_V1,
        methods: DRIVE_ABCI_METHOD_VERSIONS_V1,
        validation_and_processing: DRIVE_ABCI_VALIDATION_VERSIONS_V1,
        withdrawal_constants: DRIVE_ABCI_WITHDRAWAL_CONSTANTS_V1,
        query: DriveAbciQueryVersions {
                        max_returned_elements: 100,
            response_metadata: 0,
            proofs_query: 0,
            asset_lock_outpoint_info: FeatureVersionBounds {
                min_version: 0,
                max_version: 0,
                default_current_version: 0,
            },
            document_query: FeatureVersionBounds {
                min_version: 0,
                max_version: 0,
                default_current_version: 0,
            },
            document_sub_queries: None,
            chained_document_query: None,
            document_history: FeatureVersionBounds {
                min_version: 0,
                max_version: 0,
                default_current_version: 0,
            },
            private_document_entries: FeatureVersionBounds {
                min_version: 0,
                max_version: 0,
                default_current_version: 0,
            },
            document_query_helpers: DriveAbciDocumentQueryHelperVersions {
                compute_aggregate_mode_and_check_limit: 0,
            },
            data_contract_query_helpers: DriveAbciDataContractQueryHelperVersions {
                latest_versions_read: 0,
            },
            prefunded_specialized_balances: DriveAbciQueryPrefundedSpecializedBalancesVersions {
                balance: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
            },
            identity_based_queries: DriveAbciQueryIdentityVersions {
                identity: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                keys: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                identity_nonce: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                identity_contract_nonce: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                keys_remaining_budgets: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                balance: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                identities_balances: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                balance_and_revision: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                identity_by_unique_public_key_hash: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                identities_contract_keys: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                identity_by_non_unique_public_key_hash: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
            },
            token_queries: DriveAbciQueryTokenVersions {
                identity_token_balances: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                identities_token_balances: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                identities_token_infos: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                identity_token_infos: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                token_statuses: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                token_total_supply: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                token_direct_purchase_prices:FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                token_pre_programmed_distributions: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                token_perpetual_distribution_last_claim: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                token_contract_info: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
            },
            validator_queries: DriveAbciQueryValidatorVersions {
                proposed_block_counts_by_evonode_ids: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                proposed_block_counts_by_range: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
            },
            data_contract_based_queries: DriveAbciQueryDataContractVersions {
                data_contract: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                data_contract_history: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                data_contracts: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                data_contracts_by_range: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                data_contracts_latest_versions: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
            },
            voting_based_queries: DriveAbciQueryVotingVersions {
                vote_polls_by_end_date_query: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                contested_resource_vote_state: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                contested_resource_voters_for_identity: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                contested_resource_identity_vote_status: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                contested_resources: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                yes_no_vote_poll_state: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                masternode_yes_no_vote: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                emergency_switches: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                emergency_switch_flips: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
            },
            system: DriveAbciQuerySystemVersions {
                version_upgrade_state: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                version_upgrade_vote_status: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                epoch_infos: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                current_quorums_info: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                partial_status: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                path_elements: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                total_credits_in_platform: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                finalized_epoch_infos: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
            },
            group_queries: DriveAbciQueryGroupVersions {
                group_info: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                group_infos: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                group_actions: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                group_action_signers: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
            },
            contract_group_queries: DriveAbciQueryContractGroupVersions {
                contract_group_info: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                contract_group_members: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                contract_groups_for_contract: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
            },
            contract_moderation_queries: DriveAbciQueryContractModerationVersions {
                contract_moderation_status: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                contract_moderation_entries: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                contract_document_removals: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                contract_team_actions: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                contract_team_action_signers: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                contract_moderation_action_counts: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                contract_fee_pots: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                contract_fee_share_holding: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                contract_fee_share_holders: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
            },
            shielded_queries: DriveAbciQueryShieldedVersions {
                encrypted_notes: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                anchors: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                most_recent_anchor: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                pool_state: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                notes_count: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                nullifiers: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                max_query_chunks: 1,
            },
            address_funds_queries: DriveAbciQueryAddressFundsVersions {
                addresses_infos: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                address_info: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                addresses_trunk_state: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                addresses_branch_state: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                recent_address_balance_changes: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                recent_compacted_address_balance_changes: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                addresses_public_keys: FeatureVersionBounds {
                    min_version: 0,
                    max_version: 0,
                    default_current_version: 0,
                },
                recent_address_balance_changes_max_blocks: 100,
                recent_compacted_address_balance_changes_max_ranges: 25,
            },
        },
        checkpoints: DRIVE_ABCI_CHECKPOINT_PARAMETERS_V1,
    },
    dpp: DPPVersion {
        costs: DPP_COSTS_VERSIONS_V1,
        validation: DPP_VALIDATION_VERSIONS_V2,
        state_transition_serialization_versions: STATE_TRANSITION_SERIALIZATION_VERSIONS_V1,
        state_transition_conversion_versions: STATE_TRANSITION_CONVERSION_VERSIONS_V1,
        state_transition_method_versions: STATE_TRANSITION_METHOD_VERSIONS_V1,
        state_transitions: STATE_TRANSITION_VERSIONS_V1,
        contract_versions: CONTRACT_VERSIONS_V1,
        document_versions: DOCUMENT_VERSIONS_V1,
        identity_versions: IDENTITY_VERSIONS_V1,
        voting_versions: VOTING_VERSION_V2,
        token_versions: TOKEN_VERSIONS_V1,
        asset_lock_versions: DPP_ASSET_LOCK_VERSIONS_V1,
        methods: DPP_METHOD_VERSIONS_V1,
        factory_versions: DPP_FACTORY_VERSIONS_V1,
    },
    system_data_contracts: SYSTEM_DATA_CONTRACT_VERSIONS_V1,
    fee_version: FEE_VERSION1,
    system_limits: SystemLimits {
        max_transfer_keys_read_for_withdrawal: None,
        max_document_revisions_erased_per_transition: None,
        max_enum_violation_listed_values: None,
        max_enum_violation_listed_bytes: None,
    credit_pool_nullifier_backfill_page_size: 0,
    credit_pool_nullifier_backfill_batch_size: 0,
        estimated_contract_max_serialized_size: 16384,
        max_field_value_size: 5000,
        max_elected_moderated_field_value_size: None,
        max_document_value_depth: None,
        max_typed_array_items: 1024,
        max_index_property_name_bytes: 255,
        max_contract_schema_patterns: 32,
        max_schema_pattern_compiled_size: 131_072,
        max_schema_pattern_bytes: 256,
        max_contract_schema_pattern_bytes: 4096,
        max_schema_pattern_case_folded_code_points: 4096,
        max_compiled_contract_size: None,
        max_expanded_definitions_size: None,
        max_private_document_entry_size: None,
        private_document_store_target_chunk_bytes: None,
        private_document_store_min_chunk_power: None,
        private_document_store_max_chunk_power: None,
        max_private_document_entries_per_transition: None,
        max_private_document_targets_per_transition: None,
        max_private_document_buckets: None,
        max_private_document_stores_per_contract: None,
        max_references_per_document: 256,
        max_reference_operands: 4,
        max_reference_expression_depth: 4,
        max_document_type_requirement_slots: 4,
        max_document_type_requirement_condition_nodes: 16,
        max_document_type_requirement_condition_text_length: 256,
        max_property_constraints: 16,
        max_property_constraint_nodes: 32,
        max_property_constraint_aggregates: 4,
        max_state_transition_size: 20000, // Is different in this test version, not sure if this was a mistake
        max_witness_size: None,
        max_contract_state_transition_size: 20_000,
        // Load-bearing for state correctness, not just for throughput — see
        // SystemLimits::max_transitions_in_documents_batch. Raising it here
        // arms the defect inside drive-abci's own protocol-upgrade suite.
        max_transitions_in_documents_batch: 1,
        max_batch_proof_keys: 0,
        max_batch_proof_bytes: 0,
        withdrawal_transactions_per_block_limit: 4,
        withdrawal_pooling_candidates_per_block_limit: None,
        retry_signing_expired_withdrawal_documents_per_block_limit: 1,
        max_withdrawal_amount: 50_000_000_000_000,
        daily_withdrawal_limit_percent: None,
        core_credit_pool_unlock_limit_percent: None,
        core_credit_pool_unlock_limit_floor: None,
        large_withdrawal_min_total_credits: None,
        core_credit_pool_window_blocks: None,
        regtest_core_credit_pool_window_blocks: None,
        min_withdrawal_amount: 190_000,
        core_dust_relay_fee_per_kb: None,
        max_core_fee_per_byte: None,
        max_group_member_count: 256,
        max_contract_group_memberships_per_contract: 16,
        max_contract_group_admins: 16,
        max_contract_group_name_length: 64,
        max_contract_group_description_length: 256,
        max_contract_keywords: 50,
        min_contract_keyword_length: 3,
        max_contract_keyword_length: 50,
        min_contract_description_length: 3,
        max_contract_description_length: 100,
        min_identity_credit_transfer_amount: 100_000,
        max_keys_disabled_per_identity_update: 10,
        max_contract_moderators: 16,
        max_contract_suspension_until: 9_007_199_254_740_991,
        max_contract_moderation_reason_length: 1024,
        max_yes_no_vote_poll_minimum_voting_power: 2000,
        max_yes_no_vote_poll_minimum_voting_power_percent_of_total: 50,
        max_yes_no_vote_poll_duration_ms: 2_419_200_000, // four weeks
        min_yes_no_vote_poll_duration_ms: 604_800_000, // one week
        min_yes_no_vote_poll_supermajority_percent: 50, // a simple majority
        yes_no_vote_poll_masternode_vote_strength: 1,
        yes_no_vote_poll_evonode_vote_strength: 4,
        emergency_switch_pause_tiers: [
            EmergencySwitchPauseTier {
                share_numerator: 1,
                share_denominator: 4,
                pause_duration_ms: 60 * 60 * 1000,
            },
            EmergencySwitchPauseTier {
                share_numerator: 1,
                share_denominator: 2,
                pause_duration_ms: 6 * 60 * 60 * 1000,
            },
            EmergencySwitchPauseTier {
                share_numerator: 2,
                share_denominator: 3,
                pause_duration_ms: 10 * 24 * 60 * 60 * 1000,
            },
        ],
        emergency_switch_off_share_numerator: 3,
        emergency_switch_off_share_denominator: 4,
        max_emergency_switch_flip_changes_per_evonode: 4,
        max_contract_warnings_per_identity: 16,
        max_contract_moderation_reason_documents: 16,
        min_mainnet_contract_moderation_election_window_seconds: 86_400,
        max_contract_moderation_election_window_seconds: 2_419_200,
        min_contract_moderation_challenge_cool_down_seconds: 1_209_600,
        max_contract_moderation_challenge_cool_down_seconds: 94_608_000,
        contract_document_restore_window_ms: 604_800_000,
        max_contract_moderation_added_moderators: 15,
        max_moderation_charter_elected_members: 15,
        max_contenders_per_contest: 1_000,
        max_token_redemption_cycles: 128,
        max_evonode_reward_claim_epochs: 100,
        max_shielded_transition_actions: 16,
        shielded_action_wire_size: 2_681, // measured, see SystemLimits; client-side only
        shielded_transition_fixed_wire_size: 3_000, // measured, see SystemLimits; client-side only
        max_token_pool_notes_for_outgoing: 250,
        max_time_range_overlap_factor: None,
        max_time_range_ttl_seconds: None,
        min_time_range_ttl_drop_operations_per_write: None,
        max_time_range_ttl_drops_per_block: None,
        max_time_range_ttl_drops_per_late_block: None, // read only from protocol version 18
        late_time_range_ttl_window_ms: None, // read only from protocol version 18
        max_time_range_ttl_contract_loads_per_block: None, // read only from protocol version 18
        max_expiring_trees_per_transition: None, // read only from protocol version 18
        max_expiring_trees_in_each_long_turn: None, // read only from protocol version 18
        min_document_ttl_seconds: None,
        max_document_ttl_seconds: None,
        max_document_expirations_per_block: 0,
        max_document_expiration_weight_per_block: 0,
        max_document_expiration_weight_per_document: None, // read only from protocol version 18
        max_contested_summed_value_magnitude: None,
        max_expiring_signed_summed_value_magnitude: None,
        max_summed_value_magnitude_without_type_total: None,
        max_summed_value_magnitude_in_64_bit_sums: None,
        max_indexed_array_items: None,
        max_windowed_indexed_array_items: None,
        max_index_entries_per_document: None,
        max_choose_first_candidates: 1_000, // read only by document reference validation 0 at v14
        max_rekey_batch_moves: None,
        max_history_migration_batch_operations: None,
        max_permission_rules_per_document_type: 16, // read only by validate_permissions 0
        max_contract_roles: 16, // read only by validate_permissions 0
        max_role_delegation_depth: 4, // read only by validate_permissions 0
        max_role_classification_steps: 2_000_000, // read only by validate_permissions 0
        max_p2pqsh_keys: None, // read only from protocol version 16
        max_temporary_classical_key_lifetime_ms: None, // read only from protocol version 16
        max_temporary_classical_key_budget: None, // read only from protocol version 16
        max_document_generated_bytes: None, // read only from protocol version 16
        max_random_draw_work_per_block: None, // no type draws a value before protocol version 17
        max_random_draw_work_per_document: None, // no type draws a value before protocol version 17
        max_referenced_contracts_per_document: None, // read only from protocol version 16
        max_contract_fee_shares: 1_000_000, // read only by validate_fee_shares 0
        max_contract_fee_share_allocations: 64, // read only by validate_fee_shares 0
    },
    consensus: ConsensusVersions {
        segregated_witness_active: false,
        max_witness_bytes: 0,
        witness_retention: 0,
        tenderdash_consensus_version: 0,
        block: None,
        evidence: None,
        ordering: None,
    },
};
