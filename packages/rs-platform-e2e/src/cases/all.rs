use super::{contracts, core, documents, dpns, identities, platform};
use crate::runner::Case;

pub fn all() -> Vec<Case> {
    [
        platform::cases(),
        core::cases(),
        dpns::cases(),
        identities::cases(),
        contracts::cases(),
        documents::cases(),
    ]
    .concat()
}
