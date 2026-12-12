//! Consolidated test suite for DashPay private contact requests.

mod harness;
mod restore;
mod send;
#[cfg(feature = "shielded")]
mod shielded_journal;
mod sync;
