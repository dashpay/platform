//! What the module `points` offers the other modules of the contract.

#![no_std]

use dash_sdk_contract::prelude::*;

/// The rules points are counted by.
#[interface]
pub trait Points {
    /// The points after adding `delta`, which stay between zero and `limit`.
    fn add_points(current: i64, delta: i64, limit: i64) -> i64;
}
