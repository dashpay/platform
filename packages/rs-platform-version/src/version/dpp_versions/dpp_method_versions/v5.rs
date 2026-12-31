use crate::version::dpp_versions::dpp_method_versions::v4::DPP_METHOD_VERSIONS_V4;
use crate::version::dpp_versions::dpp_method_versions::DPPMethodVersions;

/// DPP method versions 5. Introduced in protocol v16, which raises the largest withdrawal to
/// 4000 Dash. Differs from V4 in:
///
/// - `max_withdrawal_amount_with_core_fee`, `Some(0)` rather than `None`: the largest
///   withdrawal applies to what a withdrawal pays out, so a withdrawal may reserve
///   `SystemLimits::max_withdrawal_amount` plus the Core fee of its asset unlock.
/// - `archive_fee` prices transaction bytes and declared witness bytes.
/// - `daily_withdrawal_limit`, 3 rather than 2: the relative daily limit is floored at the
///   most one withdrawal may reserve at the highest Core fee rate, where version 2 floors it
///   at `max_withdrawal_amount`, which a withdrawal's reserve can now exceed by its Core fee.
/// - `compute_shielded_withdrawal_fee`, 1 rather than 0: a shielded withdrawal pays for the
///   quorum's threshold signature on its asset unlock transaction
///   (`fee_version.processing.perform_network_threshold_signing`), as an identity withdrawal
///   does.
pub const DPP_METHOD_VERSIONS_V5: DPPMethodVersions = DPPMethodVersions {
    archive_fee: Some(0),
    max_withdrawal_amount_with_core_fee: Some(0),
    daily_withdrawal_limit: 3,
    compute_shielded_withdrawal_fee: 1,
    ..DPP_METHOD_VERSIONS_V4
};
