/// What the last blocks settle for the next ones
#[cfg(feature = "server")]
pub mod block_schedule;
/// Core fork activations module
pub mod core_fork_activations;
mod estimation_costs;
mod fetch_elements;
/// Genesis time module
#[cfg(feature = "server")]
pub mod genesis_time;
/// Pending random requests module
#[cfg(feature = "server")]
pub mod pending_random_requests;
/// Protocol version module
pub mod protocol_version;
#[cfg(all(feature = "server", any(test, feature = "structure")))]
pub(crate) mod structure;

use crate::drive::RootTree;

/// misc path
pub fn misc_path() -> [&'static [u8]; 1] {
    [Into::<&[u8; 1]>::into(RootTree::Misc)]
}

/// misc path vector
pub fn misc_path_vec() -> Vec<Vec<u8>> {
    vec![Into::<&[u8; 1]>::into(RootTree::Misc).to_vec()]
}
