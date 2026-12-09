use dpp::withdrawal::payout_policy::PayoutPolicy;

/// The policy for the requested owner, or verified non-enrollment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasternodePayoutPolicy(pub Option<PayoutPolicy>);
