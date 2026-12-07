//! Address state transition operations

mod top_up_from_asset_lock;
mod transfer;
mod withdraw;

// Re-export transfer function
pub use transfer::dash_sdk_address_transfer_funds;

// Re-export withdraw functions
pub use withdraw::{
    dash_sdk_address_withdraw_funds, dash_sdk_address_withdraw_funds_with_change_output,
};

// Re-export top-up function
pub use top_up_from_asset_lock::dash_sdk_address_top_up_from_asset_lock;

// Re-export AddressSigner for use in other modules
pub use transfer::AddressSigner;
