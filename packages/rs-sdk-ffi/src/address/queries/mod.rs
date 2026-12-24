//! Address query operations

mod address_funds_elements;
pub mod balance_changes;
pub mod branch_state;
pub mod compacted_balance_changes;
pub mod info;
pub mod infos;
pub mod public_keys;
pub mod trunk_state;

// Re-export main functions for convenient access
pub use balance_changes::dash_sdk_address_fetch_recent_balance_changes;
pub use branch_state::{dash_sdk_address_branch_query_depth, dash_sdk_address_fetch_branch_state};
pub use compacted_balance_changes::dash_sdk_address_fetch_compacted_balance_changes;
pub use info::dash_sdk_address_fetch_info;
pub use infos::dash_sdk_addresses_fetch_infos;
pub use public_keys::{
    dash_sdk_address_public_key_map_free, dash_sdk_addresses_fetch_public_keys,
    DashSDKAddressPublicKeyEntry, DashSDKAddressPublicKeyMap,
};
pub use trunk_state::dash_sdk_address_fetch_trunk_state;
