//! Dash Drive
//!
//! Decentralized storage hosted by Dash masternodes
//!

#![cfg_attr(docsrs, feature(doc_cfg))]
// Coding conventions
#![allow(clippy::result_large_err)]
#![allow(clippy::doc_lazy_continuation)]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

#[cfg(feature = "server")]
extern crate core;

/// Drive module
#[cfg(any(feature = "server", feature = "verify"))]
pub mod drive;
/// Error module
#[cfg(any(feature = "server", feature = "verify"))]
pub mod error;
/// Query module
#[cfg(any(feature = "server", feature = "verify"))]
pub mod query;

/// DPP module
#[cfg(feature = "server")]
pub use dpp;
/// GroveDB module
#[cfg(any(feature = "server", feature = "verify"))]
pub use grovedb;

/// Merk module, for tests that build and read proofs of the version Drive verifies
#[cfg(any(feature = "server", feature = "verify"))]
pub use grovedb_merk;

/// Re-exported so downstream crates can build `AxisQuery`-shaped
/// [`grovedb::PathQuery`]s without a direct dependency.
pub use grovedb_query;

#[cfg(feature = "server")]
pub use grovedb_path;

#[cfg(feature = "server")]
pub use grovedb_costs;

#[cfg(feature = "server")]
pub use grovedb_storage;
/// Drive Cache
#[cfg(feature = "server")]
pub mod cache;
#[cfg(any(feature = "server", feature = "verify"))]
pub mod config;
/// Fees module
#[cfg(feature = "server")]
pub mod fees;
#[cfg(feature = "server")]
mod open;
#[cfg(feature = "server")]
mod prove;
/// State transition action module
#[cfg(feature = "server")]
pub mod state_transition_action;
/// The complete GroveDB structure of Drive described as code
#[cfg(all(feature = "server", any(test, feature = "structure")))]
pub mod structure;
/// Util module
#[cfg(any(feature = "server", feature = "verify", feature = "fixtures-and-mocks"))]
pub mod util;
/// Contains a set of useful grovedb proof verification functions
#[cfg(any(feature = "server", feature = "verify"))]
pub mod verify;
