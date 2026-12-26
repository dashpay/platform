use super::{
    atomic_batch, contracts, core, dashpay, documents, dpns, identities, index_only, keep_history,
    platform, withdrawals,
};
use crate::runner::Case;

pub fn all() -> Vec<Case> {
    [
        platform::cases(),
        core::cases(),
        dpns::cases(),
        dashpay::cases(),
        identities::cases(),
        contracts::cases(),
        documents::cases(),
        atomic_batch::cases(),
        index_only::cases(),
        keep_history::cases(),
        withdrawals::cases(),
    ]
    .concat()
}
