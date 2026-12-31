#[cfg(feature = "server")]
mod add_balance_to_address;
/// Cost estimation for address balance operations.
#[cfg(feature = "server")]
mod estimated_costs;
/// Functionality for fetching data from GroveDB.
#[cfg(feature = "server")]
pub mod fetch;
/// Creates the tree of the public keys stored for addresses.
#[cfg(feature = "server")]
mod insert_address_public_keys_tree;
#[cfg(all(feature = "server", any(test, feature = "structure")))]
pub(crate) mod structure;

/// Tools for generating and verifying cryptographic proofs.
#[cfg(feature = "server")]
pub mod prove;

/// Query-building and execution utilities for GroveDB.
pub mod queries;
#[cfg(feature = "server")]
mod remove_balance_from_address;
#[cfg(feature = "server")]
mod set_balance_to_address;
#[cfg(feature = "server")]
mod store_address_public_key;
