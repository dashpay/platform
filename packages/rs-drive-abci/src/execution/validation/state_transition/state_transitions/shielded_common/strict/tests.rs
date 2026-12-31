use super::{
    reconstruct_bundle, verify_bundles_strict, verify_bundles_with, ProofInvalid,
    ShieldedBundleInput, SignatureInvalid,
};
use crate::execution::validation::state_transition::shielded_common::{
    verify_bundle, FLAGS_SPENDS_AND_OUTPUTS,
};
use crate::execution::validation::state_transition::test_helpers::{
    get_proving_key, serialize_authorized_bundle_with_flags,
};
use dpp::shielded::SerializedAction;
use grovedb_commitment_tree::{
    redpallas, Anchor, Authorized, Builder, Bundle, BundleType, DashMemo, FullViewingKey,
    NoteValue, Scope, SpendingKey,
};
use rand::{rngs::StdRng, SeedableRng};
use std::sync::LazyLock;

static ONE: LazyLock<Fixture> = LazyLock::new(|| prove(1));
static TWO: LazyLock<Fixture> = LazyLock::new(|| prove(2));
static THREE: LazyLock<Fixture> = LazyLock::new(|| prove(3));

#[derive(Clone)]
struct Fixture {
    actions: Vec<SerializedAction>,
    flags: u8,
    value_balance: i64,
    anchor: [u8; 32],
    proof: Vec<u8>,
    binding_signature: [u8; 64],
    sighash: [u8; 32],
}

fn prove(count: u8) -> Fixture {
    let mut rng = StdRng::seed_from_u64(count.into());
    let sk = SpendingKey::from_bytes([7; 32]).unwrap();
    let recipient = FullViewingKey::from(&sk).address_at(0u32, Scope::External);
    // Coinbase permits a single output without padding to two actions.
    let kind = if count == 1 {
        BundleType::Coinbase
    } else {
        BundleType::DEFAULT
    };
    let mut builder = Builder::<DashMemo>::new(kind, Anchor::empty_tree());
    for _ in 0..count {
        builder
            .add_output(None, recipient, NoteValue::from_raw(1000), [0; 36])
            .unwrap();
    }
    let (unsigned, _) = builder.build::<i64>(&mut rng).unwrap().unwrap();
    let sighash = [count; 32];
    let signed = orchard_prover::create_proof(unsigned, get_proving_key(), &mut rng)
        .unwrap()
        .apply_signatures(rng, sighash, &[])
        .unwrap();
    let (actions, flags, value_balance, anchor, proof, binding_signature) =
        serialize_authorized_bundle_with_flags(&signed);
    assert_eq!(actions.len(), usize::from(count));
    Fixture {
        actions,
        flags,
        value_balance,
        anchor,
        proof,
        binding_signature,
        sighash,
    }
}

impl Fixture {
    fn input(&self) -> ShieldedBundleInput<'_> {
        ShieldedBundleInput {
            actions: &self.actions,
            flags: self.flags,
            value_balance: self.value_balance,
            anchor: &self.anchor,
            proof: &self.proof,
            binding_signature: &self.binding_signature,
            sighash: &self.sighash,
        }
    }

    fn bundle(&self) -> Bundle<Authorized, i64, DashMemo> {
        reconstruct_bundle(
            &self.actions,
            self.flags,
            self.value_balance,
            &self.anchor,
            &self.proof,
            &self.binding_signature,
        )
        .unwrap()
    }

    fn assert_signatures_verify(&self) {
        let bundle = self.bundle();
        for action in bundle.actions() {
            action
                .rk()
                .verify(&self.sighash, action.authorization())
                .unwrap();
        }
        bundle
            .binding_validating_key()
            .verify(&self.sighash, bundle.authorization().binding_signature())
            .unwrap();
    }
}

fn assert_signature_invalid(inputs: &[ShieldedBundleInput<'_>]) {
    assert_eq!(verify_bundles_strict(inputs), Err(SignatureInvalid));
    assert_eq!(
        verify_bundles_with(inputs, |_| panic!("proof verification must not run")),
        Err(SignatureInvalid)
    );
}

#[test]
fn should_verify_one_two_and_three_actions_and_a_pair_with_distinct_sighashes() {
    for fixture in [&*ONE, &*TWO, &*THREE] {
        assert_eq!(verify_bundles_strict(&[fixture.input()]), Ok(()));
        verify_bundle(&fixture.bundle(), &fixture.sighash).unwrap();
    }
    assert_eq!(verify_bundles_strict(&[ONE.input(), TWO.input()]), Ok(()));
}

#[test]
fn should_report_proof_failure_only_after_every_signature_verifies() {
    let mut bad = TWO.clone();
    *bad.proof.last_mut().unwrap() ^= 1;
    bad.assert_signatures_verify();
    assert_eq!(verify_bundles_strict(&[bad.input()]), Err(ProofInvalid));
    assert_eq!(
        verify_bundles_strict(&[ONE.input(), bad.input()]),
        Err(ProofInvalid)
    );

    let mut spend = bad.clone();
    spend.actions.last_mut().unwrap().spend_auth_sig = [0; 64];
    assert_signature_invalid(&[spend.input()]);
    bad.binding_signature = [0; 64];
    assert_signature_invalid(&[bad.input()]);
}

#[test]
fn should_check_signatures_in_the_second_bundle_before_the_first_proof() {
    let mut second = TWO.clone();
    second.binding_signature = [0; 64];
    assert_signature_invalid(&[ONE.input(), second.input()]);
    let mut first = ONE.clone();
    *first.proof.last_mut().unwrap() ^= 1;
    assert_eq!(verify_bundles_strict(&[first.input()]), Err(ProofInvalid));
    assert_signature_invalid(&[first.input(), second.input()]);
    let mut second = TWO.clone();
    second.actions.last_mut().unwrap().spend_auth_sig = [0; 64];
    assert_signature_invalid(&[first.input(), second.input()]);
}

#[test]
fn should_bind_each_slot_to_its_sighash_and_reject_changed_circuit_inputs() {
    let mut wrong = TWO.input();
    wrong.sighash = &ONE.sighash;
    assert_signature_invalid(&[ONE.input(), wrong]);
    let mut changed = ONE.input();
    changed.flags = FLAGS_SPENDS_AND_OUTPUTS;
    assert_eq!(verify_bundles_strict(&[changed]), Err(ProofInvalid));
    let mut changed = ONE.input();
    changed.anchor = &[1; 32];
    assert_eq!(verify_bundles_strict(&[changed]), Err(ProofInvalid));
    let mut changed = ONE.input();
    changed.value_balance = 0;
    assert_signature_invalid(&[changed]);
}

#[test]
fn should_refuse_empty_or_malformed_bundles_and_short_or_long_proofs() {
    assert_signature_invalid(&[]);
    let mut malformed = ONE.input();
    malformed.anchor = &[0xff; 32];
    assert_signature_invalid(&[malformed]);
    let mut changed = ONE.clone();
    changed.proof.push(0);
    assert_signature_invalid(&[changed.input()]);
    changed.proof.pop();
    changed.proof.pop();
    assert_signature_invalid(&[changed.input()]);
}

#[test]
fn should_refuse_repeated_keys_even_when_each_signature_verifies() {
    for mut repeated in [TWO.clone(), THREE.clone()] {
        let first = repeated.actions.first().unwrap().clone();
        let last = repeated.actions.last_mut().unwrap();
        last.rk = first.rk;
        last.spend_auth_sig = first.spend_auth_sig;
        repeated.assert_signatures_verify();
        assert_signature_invalid(&[repeated.input()]);
    }
}

#[test]
fn should_refuse_identity_binding_key_even_when_the_zero_signature_verifies() {
    let mut identity = ONE.clone();
    identity.value_balance = 0;
    identity.actions.first_mut().unwrap().cv_net = [0; 32];
    // With the identity key, R = identity and S = 0 satisfy the equation for any digest.
    identity.binding_signature = [0; 64];
    assert!(identity.bundle().binding_validating_key().is_identity());
    identity.assert_signatures_verify();
    assert_signature_invalid(&[identity.input()]);
}

// S + q has the same residue as the valid S. A reducing parser would accept it.
fn add_scalar_modulus(signature: &mut [u8; 64]) {
    let q =
        hex::decode("40000000000000000000000000000000224698fc0994a8dd8c46eb2100000001").unwrap();
    let (_, s) = signature.split_at_mut(32);
    let mut carry = false;
    for (byte, modulus) in s.iter_mut().zip(q.into_iter().rev()) {
        let (sum, a) = byte.overflowing_add(modulus);
        let (sum, b) = sum.overflowing_add(u8::from(carry));
        *byte = sum;
        carry = a || b;
    }
    assert!(!carry);
}

fn assert_rejected_for_both_signatures(mutate: impl Fn(&mut [u8; 64])) {
    let mut spend = TWO.clone();
    mutate(&mut spend.actions.last_mut().unwrap().spend_auth_sig);
    let bundle = spend.bundle();
    let action = bundle.actions().last();
    assert!(action
        .rk()
        .verify(&spend.sighash, action.authorization())
        .is_err());
    assert_signature_invalid(&[spend.input()]);

    let mut binding = TWO.clone();
    mutate(&mut binding.binding_signature);
    let bundle = binding.bundle();
    assert!(bundle
        .binding_validating_key()
        .verify(&binding.sighash, bundle.authorization().binding_signature())
        .is_err());
    assert_signature_invalid(&[binding.input()]);
}

#[test]
fn should_refuse_noncanonical_spend_and_binding_scalars_without_reduction() {
    assert_rejected_for_both_signatures(add_scalar_modulus);
}

#[test]
fn should_refuse_noncanonical_spend_and_binding_points() {
    // The Pallas base field modulus itself is outside the canonical coordinate range.
    let mut x =
        hex::decode("40000000000000000000000000000000224698fc094cf91b992d30ed00000001").unwrap();
    x.reverse();
    let r: [u8; 32] = x.try_into().unwrap();
    assert!(redpallas::VerificationKey::<redpallas::Binding>::try_from(r).is_err());
    // A reducing decoder would map x = p to the identity. Under the identity key,
    // that would make this signature valid, independently of the challenge.
    let identity = redpallas::VerificationKey::<redpallas::Binding>::try_from([0; 32]).unwrap();
    let mut sig = [0; 64];
    identity.verify(&ONE.sighash, &sig.into()).unwrap();
    sig.split_at_mut(32).0.copy_from_slice(&r);
    assert!(identity.verify(&ONE.sighash, &sig.into()).is_err());
    assert_rejected_for_both_signatures(|sig| sig.split_at_mut(32).0.copy_from_slice(&r));
}
