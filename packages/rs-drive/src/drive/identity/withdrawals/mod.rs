/// Functions related to withdrawal documents
pub mod document;
#[cfg(all(feature = "server", any(test, feature = "structure")))]
pub(crate) mod structure;

mod calculate_current_withdrawal_limit;

/// How long an entry counts against (a withdrawal reservation) or toward (a credit inflow) the
/// daily withdrawal limit: 25 hours, a day plus an hour of slack. The two must expire on the
/// same schedule so a deposit and the withdrawal it funds cancel exactly over the whole window.
// Best to use a constant here and not a versioned item as this most likely will not change
pub const DAY_AND_A_HOUR_IN_MS: dpp::prelude::TimestampMillis = 90_000_000; //25 hours
/// Functions related to the Core credit pool balances the Core-anchored withdrawal limit reads
pub mod fetch_core_credit_pool_balances;
/// Functions related to what pooled withdrawals take out of Core's credit pool once mined
pub mod fetch_in_flight_withdrawal_amount;
/// Functions related to the Core credit pool balances the Core-anchored withdrawal limit reads
pub mod fetch_last_recorded_core_credit_pool_height;
/// Functions related to the per-block record of total credits the daily withdrawal limit reads
pub mod fetch_total_credits_in_platform_a_day_ago;
/// Functions and constants related to GroveDB paths
pub mod paths;
/// Functions related to the Core blocks the Core-anchored withdrawal limit reads
pub mod record_core_credit_pool_blocks;
/// Functions related to the per-block record of credit inflows the daily withdrawal limit adds
pub mod record_credit_inflow;
/// Functions related to the per-block record of total credits the daily withdrawal limit reads
pub mod record_total_credits_history;
/// Functions related to the removal of what the withdrawal limits no longer read
pub mod remove_expired_withdrawal_limit_entries;
/// Functions related to withdrawal transactions
pub mod transaction;
mod withdrawal_flow_expiration;
