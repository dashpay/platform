// Contested resource transitions (write path)
pub mod cast_vote;

// Re-export all public functions for convenient access
pub use cast_vote::{
    contested_resource_vote_from_ffi, dash_sdk_contested_resource_cast_vote,
    dash_sdk_contested_resource_cast_vote_with_signer,
    dash_sdk_contested_resource_cast_vote_with_signer_with_wait_result,
    dash_sdk_contested_resource_cast_vote_with_wait_result,
};
