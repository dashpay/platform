//! State transitions used to put changed objects to the Dash Platform.
pub mod address_credit_withdrawal;
pub(crate) mod address_inputs;
pub mod asset_lock_submission;
/// Re-export the canonical address-input fetch + hard balance check so
/// downstream crates (e.g. platform-wallet's shield path) reuse it
/// instead of re-implementing the fetch-and-validate dance.
pub use address_inputs::fetch_inputs_with_nonce;
pub mod batch;
pub mod broadcast;
pub(crate) mod broadcast_identity;
pub mod broadcast_request;
/// Registering a new identity with its keys checked first at the network's protocol version.
pub mod checked_identity_create;
pub mod contract_fee_claim;
pub mod contract_user_moderation;
pub mod fee_shares;
#[cfg(feature = "shielded")]
pub mod identity_create_from_shielded_pool;
pub mod identity_intent;
/// Shielded pool to an existing identity's balance.
pub mod identity_top_up_from_shielded_pool;
pub mod masternode_vote_keys;
pub mod node_status;
pub mod outcome;
/// What this client knows of the state transitions it sent itself.
pub mod own_submissions;
/// Shielded pool to entries of a private document type's store.
pub mod private_document_create_from_shielded_pool;
pub mod purchase_document;
pub mod put_contract;
pub mod put_document;
pub mod put_identity;
pub mod put_settings;
#[cfg(feature = "shielded")]
pub mod shield;
#[cfg(feature = "shielded")]
pub mod shield_from_asset_lock;
/// Identity balance to shielded pool.
pub mod shield_from_identity;
#[cfg(feature = "shielded")]
pub mod shielded_transfer;
#[cfg(feature = "shielded")]
pub mod shielded_withdrawal;
pub(crate) mod sign_and_send;
pub mod smart_contract;
pub mod status_by_hash;
pub mod top_up_address;
pub mod top_up_identity;
pub mod top_up_identity_from_addresses;
pub mod transfer;
pub mod transfer_address_funds;
pub mod transfer_document;
pub mod transfer_to_addresses;
mod txid;
#[cfg(feature = "shielded")]
pub mod unshield;
/// Choosing the key an identity update is signed with.
pub mod update_identity;
pub mod update_identity_key_limits;
pub mod update_price_of_document;
pub(crate) mod validation;
pub mod vote;
pub mod waitable;
pub mod withdraw_from_identity;
pub use txid::TxId;
pub use withdraw_from_identity::{
    withdrawal_core_fee_per_byte_or_default, DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE,
};
