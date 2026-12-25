//! Storage of the emergency switches (protocol version 16): each evonode's flip of each
//! switch, and each switch's status. The layout is described in [`paths`].

#[cfg(feature = "server")]
mod fetch_emergency_switch_flip;
#[cfg(feature = "server")]
mod fetch_emergency_switch_flips;
#[cfg(feature = "server")]
mod fetch_emergency_switch_statuses;
#[cfg(feature = "server")]
mod insert_emergency_switch_trees;
/// Paths and path queries of the emergency switches branch
pub mod paths;
#[cfg(feature = "server")]
mod register_emergency_switch_flip;
#[cfg(feature = "server")]
mod remove_emergency_switch_flips_given_by_identities;
#[cfg(feature = "server")]
mod store_emergency_switch_status;
