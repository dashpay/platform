use crate::version::dpp_versions::dpp_method_versions::DPPMethodVersions;

/// DPP method versions 3. Introduced in protocol v14: `daily_withdrawal_limit` 1 → 2 replaces the
/// flat daily withdrawal limit with a percentage of the total credits Platform held a day ago
/// (`SystemLimits::daily_withdrawal_limit_percent`), `core_credit_pool_unlock_limit` `None ->
/// Some(0)` adds the Core-anchored withdrawal limit, and `credit_pool_bundle_binding`
/// `None` → `Some(0)` binds a kind tag and an owner into the credit pool's outputs-only bundles.
/// Everything else matches V2.
pub const DPP_METHOD_VERSIONS_V3: DPPMethodVersions = DPPMethodVersions {
    archive_fee: None,
    epoch_core_reward_credits_for_distribution: 0,
    daily_withdrawal_limit: 2,
    max_withdrawal_amount_with_core_fee: None,
    deduct_fee_from_outputs_or_remaining_balance_of_inputs: 0,
    compute_minimum_shielded_fee: 0,
    compute_shielded_withdrawal_fee: 0,
    shielded_extra_sighash_data: 0,
    core_credit_pool_unlock_limit: Some(0),
    credit_pool_bundle_binding: Some(0),
    token_pool_paid_fee_binding: None,
};
