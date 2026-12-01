use crate::version::system_limits::v5::SYSTEM_LIMITS_V5;
use crate::version::system_limits::SystemLimits;

/// System limits for protocol version 16. Relative to `SYSTEM_LIMITS_V5`, which protocol
/// version 15 runs on:
///
/// * Withdrawals: one withdrawal pays out at most 4000 Dash (`max_withdrawal_amount`, 500 Dash
///   before), on the identity, the address and the shielded path alike. Protocol version 16
///   applies the limit after the Core fee (`max_withdrawal_amount_with_core_fee` `Some(0)`),
///   so a withdrawal of 4000 Dash plus that fee pays out exactly 4000 Dash, the collateral of
///   an evonode; up to protocol version 15 it limits the amount before the fee.
/// * Pooling: the Core-anchored limit admits a withdrawal larger than
///   `core_credit_pool_unlock_limit_percent` (15) of Core's credit pool, and than
///   `core_credit_pool_unlock_limit_floor` (1500 Dash, which may not rise above Core's 2000),
///   only once the pool has grown: a 4000 Dash withdrawal needs a pool of about 26,667 Dash.
///   `pool_withdrawals_into_transactions_queue` 3 passes over a withdrawal that does not fit
///   and pools the ones behind it, among the first 16 queued withdrawals it reads per block
///   (`withdrawal_pooling_candidates_per_block_limit`, `None` before): the 4 it may pool
///   (`withdrawal_transactions_per_block_limit`), the 6 that can be larger than 15% of Core's
///   credit pool at once, and 6 to spare.
pub const SYSTEM_LIMITS_V6: SystemLimits = SystemLimits {
    max_withdrawal_amount: 400_000_000_000_000, // changed: 4000 Dash (500 Dash before)
    withdrawal_pooling_candidates_per_block_limit: Some(16), // changed: pooling reads the first 16 queued withdrawals and passes over one that does not fit
    ..SYSTEM_LIMITS_V5
};
