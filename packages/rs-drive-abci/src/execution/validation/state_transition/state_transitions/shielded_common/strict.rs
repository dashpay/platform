use super::{get_verifying_key, reconstruct_bundle};
use dpp::shielded::SerializedAction;
use grovedb_commitment_tree::{Authorized, Bundle, DashMemo};
#[cfg(test)]
use std::cell::Cell;
use std::collections::BTreeSet;
use thiserror::Error;

use ShieldedBundleVerificationFailure::{ProofInvalid, SignatureInvalid};

/// One joined Orchard bundle and the digest its spend and binding signatures authorize.
#[derive(Clone, Copy)]
pub struct ShieldedBundleInput<'a> {
    /// Actions with their spend authorization signatures.
    pub actions: &'a [SerializedAction],
    /// Orchard flags fixed by the transition and slot.
    pub flags: u8,
    /// Signed net value leaving the pool.
    pub value_balance: i64,
    /// Commitment tree root.
    pub anchor: &'a [u8; 32],
    /// Proof bytes matched to the signed declaration by the split-form decoder.
    pub proof: &'a [u8],
    /// RedPallas binding signature.
    pub binding_signature: &'a [u8; 64],
    /// Split or group sighash for this slot.
    pub sighash: &'a [u8; 32],
}

/// Which phase refused a transition's Orchard bundles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ShieldedBundleVerificationFailure {
    /// Structure or signature verification failed before all signers were authenticated.
    #[error("invalid Orchard bundle structure or signature")]
    SignatureInvalid,
    /// Every bundle signature verified, then a Halo 2 proof failed.
    #[error("invalid Orchard proof")]
    ProofInvalid,
}

/// Verify all Orchard bundles of one split-form transition, including both slots of a
/// token payment. The caller supplies the joined bundles after checking the declared
/// proof hashes and ordinary signatures. Only a proof failure then establishes that
/// every signer authorized the failed attempt.
pub fn verify_bundles_strict(
    inputs: &[ShieldedBundleInput<'_>],
) -> Result<(), ShieldedBundleVerificationFailure> {
    SignedBundles::verify_signatures(inputs)?.verify_proofs()
}

type OrchardBundle = Bundle<Authorized, i64, DashMemo>;

/// Bundles whose signatures all verified. Admission can now reserve the replay
/// key and wait until fee validation succeeds before doing any proof work.
pub(crate) struct SignedBundles(Vec<OrchardBundle>);

#[cfg(test)]
thread_local! {
    static SIGNATURE_CHECKS: Cell<usize> = const { Cell::new(0) };
    static PROOF_CHECKS: Cell<usize> = const { Cell::new(0) };
}

impl SignedBundles {
    #[cfg(test)]
    pub(crate) fn verification_counts() -> (usize, usize) {
        (SIGNATURE_CHECKS.get(), PROOF_CHECKS.get())
    }

    pub(crate) fn verify_signatures(
        inputs: &[ShieldedBundleInput<'_>],
    ) -> Result<Self, ShieldedBundleVerificationFailure> {
        #[cfg(test)]
        SIGNATURE_CHECKS.set(SIGNATURE_CHECKS.get() + 1);
        if inputs.is_empty() {
            return Err(SignatureInvalid);
        }
        inputs
            .iter()
            .map(verify_signatures)
            .collect::<Result<_, _>>()
            .map(Self)
    }

    pub(crate) fn verify_proofs(self) -> Result<(), ShieldedBundleVerificationFailure> {
        #[cfg(test)]
        PROOF_CHECKS.set(PROOF_CHECKS.get() + 1);
        self.verify_with(|bundle| bundle.verify_proof(get_verifying_key()).is_ok())
    }

    fn verify_with(
        self,
        verify_proof: impl Fn(&OrchardBundle) -> bool,
    ) -> Result<(), ShieldedBundleVerificationFailure> {
        if !self.0.iter().all(verify_proof) {
            return Err(ProofInvalid);
        }
        Ok(())
    }
}

#[cfg(test)]
fn verify_bundles_with(
    inputs: &[ShieldedBundleInput<'_>],
    verify_proof: impl Fn(&OrchardBundle) -> bool,
) -> Result<(), ShieldedBundleVerificationFailure> {
    SignedBundles::verify_signatures(inputs)?.verify_with(verify_proof)
}

fn verify_signatures(
    input: &ShieldedBundleInput<'_>,
) -> Result<OrchardBundle, ShieldedBundleVerificationFailure> {
    // Check the circuit's fixed proof size before decoding actions or copying the proof.
    let expected = input
        .actions
        .len()
        .checked_mul(2272)
        .and_then(|size| size.checked_add(2720));
    if expected != Some(input.proof.len()) {
        return Err(SignatureInvalid);
    }

    let bundle = reconstruct_bundle(
        input.actions,
        input.flags,
        input.value_balance,
        input.anchor,
        input.proof,
        input.binding_signature,
    )
    .map_err(|_| SignatureInvalid)?;

    // Repeated keys would make signatures interchangeable within this bundle.
    let mut keys = BTreeSet::new();
    if bundle
        .actions()
        .iter()
        .any(|action| !keys.insert(action.rk()))
    {
        return Err(SignatureInvalid);
    }
    // RedDSA accepts the identity, for which the signature equation loses the message term.
    let binding_key = bundle.binding_validating_key();
    if binding_key.is_identity() {
        return Err(SignatureInvalid);
    }

    // Signature::from only splits R || S. RedPallas verify decodes R as a canonical
    // Pallas point and S as a field element strictly below the scalar modulus.
    for action in bundle.actions() {
        action
            .rk()
            .verify(input.sighash, action.authorization())
            .map_err(|_| SignatureInvalid)?;
    }
    binding_key
        .verify(input.sighash, bundle.authorization().binding_signature())
        .map_err(|_| SignatureInvalid)?;
    Ok(bundle)
}

#[cfg(test)]
mod tests;
