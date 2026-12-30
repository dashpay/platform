use crate::version::system_limits::{EmergencySwitchPauseTier, SystemLimits};

pub const SYSTEM_LIMITS_V1: SystemLimits = SystemLimits {
    max_transfer_keys_read_for_withdrawal: None,
    max_document_revisions_erased_per_transition: None,
    max_enum_violation_listed_values: None,
    max_enum_violation_listed_bytes: None,
    credit_pool_nullifier_backfill_page_size: 0,
    credit_pool_nullifier_backfill_batch_size: 0,
    estimated_contract_max_serialized_size: 16384,
    max_field_value_size: 5120, //5 KiB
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
    max_state_transition_size: 20480, //20 KiB
    max_witness_size: None,
    max_contract_state_transition_size: 20_480,
    // TODO: this is currently capped at 1 because the batch state-transition
    // pipeline has known correctness issues with multi-transition batches:
    //   - It is not atomic: when one transition errors, earlier successful
    //     transitions inside the same batch are still applied to state.
    //   - Nonce-bump semantics for mixed success/failure batches are not
    //     well-defined: it is unclear whether to bump the nonce for the
    //     failed transition only, for all transitions, or for none — and the
    //     transformer/dispatch code does not consistently express any of
    //     those policies (see issue #2867).
    //   - The transitions of one batch are flattened into a single GroveDB
    //     batch whose document operations cannot see each other, so two of
    //     them that jointly empty an index group leave the group tree behind
    //     — a document-less group that still ranks, and still proves. See
    //     SystemLimits::max_transitions_in_documents_batch.
    //   - indexOnly (PV14) state probes see only pre-batch state, and the
    //     DPP duplicate check fingerprints (type, id) — while two indexOnly
    //     creates (or two delete-by-values) with different entropy-derived
    //     ids can address the very same index entries. Both would validate
    //     and then collide as duplicate operations for one qualified key
    //     inside the grove batch. Lifting the cap requires cross-sibling
    //     derived-entry tracking in batch state validation.
    // Before lifting this cap above 1, the whole batch validation +
    // transformer + nonce-bump path must be reviewed and the atomicity /
    // nonce semantics fixed. Pulling the cap higher today would expose
    // those bugs to mainnet traffic.
    max_transitions_in_documents_batch: 1,
    max_paid_rewinds_per_block: None,
    max_batch_proof_keys: 0,
    max_batch_proof_bytes: 0,
    withdrawal_transactions_per_block_limit: 4,
    withdrawal_pooling_candidates_per_block_limit: None,
    retry_signing_expired_withdrawal_documents_per_block_limit: 1,
    max_withdrawal_amount: 50_000_000_000_000, //500 Dash
    daily_withdrawal_limit_percent: None,      // relative daily withdrawal limit arrives in v14
    core_credit_pool_unlock_limit_percent: None,
    core_credit_pool_unlock_limit_floor: None,
    large_withdrawal_min_total_credits: None, // large withdrawals are held to Platform's total credits from v16
    core_credit_pool_window_blocks: None,
    regtest_core_credit_pool_window_blocks: None,
    // = dpp MIN_WITHDRAWAL_AMOUNT: ASSET_UNLOCK_TX_SIZE(190) * MIN_CORE_FEE_PER_BYTE(1)
    // * CREDITS_PER_DUFF(1000) = 190_000 credits = 190 duffs.
    min_withdrawal_amount: 190_000,
    core_dust_relay_fee_per_kb: None, // expired dust withdrawals fail from v14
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
    min_yes_no_vote_poll_duration_ms: 604_800_000,   // one week
    min_yes_no_vote_poll_supermajority_percent: 50,  // a simple majority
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
    min_mainnet_contract_moderation_election_window_seconds: 86_400, // one day
    max_contract_moderation_election_window_seconds: 2_419_200,      // four weeks
    min_contract_moderation_challenge_cool_down_seconds: 1_209_600,  // two weeks
    max_contract_moderation_challenge_cool_down_seconds: 94_608_000, // three years of 365 days
    contract_document_restore_window_ms: 604_800_000,                // 7 days
    max_contract_moderation_added_moderators: 15,
    max_moderation_charter_elected_members: 15,
    max_contenders_per_contest: 1_000,
    max_token_redemption_cycles: 128,
    max_evonode_reward_claim_epochs: 100,
    // NOTE: the Halo 2 proof grows with the action count (~2,273 B/action on
    // top of the 408 B serialized action), so a transition's on-wire size is
    // ~2,681 B per action + ~2,930 B fixed (measured: 2 actions → 8,294 B,
    // 6 → 19,018 B). The effective per-transition action bound under the
    // 20 KiB `max_state_transition_size` is therefore 6, NOT this cap — 16
    // only becomes reachable if the size limit is raised. Pinned by dpp's
    // `seed_pool_batch_fits_max_state_transition_size` signing test.
    max_shielded_transition_actions: 16,
    shielded_action_wire_size: 2_681, // measured, see SystemLimits; client-side only
    shielded_transition_fixed_wire_size: 3_000, // measured, see SystemLimits; client-side only
    max_token_pool_notes_for_outgoing: 250,
    max_time_range_overlap_factor: None,
    max_time_range_ttl_seconds: None,
    min_time_range_ttl_drop_operations_per_write: None,
    max_time_range_ttl_drops_per_block: None,
    max_time_range_ttl_drops_per_late_block: None, // read only from protocol version 18
    late_time_range_ttl_window_ms: None,           // read only from protocol version 18
    max_time_range_ttl_contract_loads_per_block: None, // read only from protocol version 18
    max_expiring_trees_per_transition: None,       // read only from protocol version 18
    max_expiring_trees_in_each_long_turn: None,    // read only from protocol version 18
    min_document_ttl_seconds: None,
    max_document_ttl_seconds: None,
    max_document_expirations_per_block: 0,
    max_document_expiration_weight_per_block: 0,
    max_document_expiration_weight_per_document: None,
    max_contested_summed_value_magnitude: None, // read only by parser generation 3 (v14)
    max_expiring_signed_summed_value_magnitude: None, // read only by parser generation 3 (v14)
    max_summed_value_magnitude_without_type_total: None, // read from protocol version 15
    max_summed_value_magnitude_in_64_bit_sums: None, // read from protocol version 15
    max_indexed_array_items: None,
    max_windowed_indexed_array_items: None,
    max_index_entries_per_document: None,
    max_choose_first_candidates: 1_000, // read only by document reference validation 0 at v14
    max_rekey_batch_moves: None,        // read only by the protocol version 14 upgrade
    max_history_migration_batch_operations: None, // read only by the protocol version 15 upgrade
    max_permission_rules_per_document_type: 16, // read only by validate_permissions 0
    max_contract_roles: 16,             // read only by validate_permissions 0
    max_role_delegation_depth: 4,       // read only by validate_permissions 0
    max_role_classification_steps: 2_000_000, // read only by validate_permissions 0
    max_p2pqsh_keys: None,              // read only from protocol version 16
    max_temporary_classical_key_lifetime_ms: None, // read only from protocol version 16
    max_temporary_classical_key_budget: None, // read only from protocol version 16
    max_document_generated_bytes: None, // read only from protocol version 16
    max_random_draw_work_per_block: None, // no type draws a value before protocol version 17
    max_random_draw_work_per_document: None, // no type draws a value before protocol version 17
    max_referenced_contracts_per_document: None, // read only from protocol version 16
    max_contract_fee_shares: 1_000_000, // read only by validate_fee_shares 0
    max_contract_fee_share_allocations: 64, // read only by validate_fee_shares 0
};
