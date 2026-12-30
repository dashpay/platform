//! Creates the Halo 2 proof of an Orchard bundle.
//!
//! `Bundle::create_proof` is generic, so the crate that calls it compiles the whole prover, at that
//! crate's optimization level. In a dev or test build that makes a proof take four times the CPU
//! time. Nothing here is generic, and the workspace's profiles always optimize this crate.

use orchard::builder::{BuildError, InProgress, Unauthorized, Unproven};
use orchard::circuit::ProvingKey;
use orchard::memo::DashMemo;
use orchard::{Bundle, Proof};
use rand_core::RngCore;

/// Creates the proof of a bundle that is built and not yet signed.
pub fn create_proof(
    bundle: Bundle<InProgress<Unproven, Unauthorized>, i64, DashMemo>,
    proving_key: &ProvingKey,
    rng: &mut dyn RngCore,
) -> Result<Bundle<InProgress<Proof, Unauthorized>, i64, DashMemo>, BuildError> {
    bundle.create_proof(proving_key, rng)
}
