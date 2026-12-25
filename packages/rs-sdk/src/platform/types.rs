//! Type-specific implementation for various dpp object types to make queries more convenient and intuitive.
pub mod epoch;
pub mod evonode;
pub mod finalized_epoch;
pub mod identity;
pub mod identity_with_keys;
#[cfg(all(test, feature = "mocks"))]
mod identity_with_keys_tests;
pub mod proposed_blocks;
pub mod shielded;
mod total_credits_in_platform;
pub mod version_votes;
