use crate::version::dpp_versions::dpp_method_versions::DPPMethodVersions;
pub const DPP_METHOD_VERSIONS_V1: DPPMethodVersions = DPPMethodVersions {
    archive_fee: None,
    epoch_core_reward_credits_for_distribution: 0,
    daily_withdrawal_limit: 0,
    max_withdrawal_amount_with_core_fee: None,
    deduct_fee_from_outputs_or_remaining_balance_of_inputs: 0,
    compute_minimum_shielded_fee: 0,
    compute_shielded_withdrawal_fee: 0,
    shielded_extra_sighash_data: 0,
    core_credit_pool_unlock_limit: None,
    credit_pool_bundle_binding: None,
    token_pool_paid_fee_binding: None,
};
