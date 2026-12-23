//! Signing tests for `ShieldFromAssetLockTransition` (Type 18).
//!
//! Covers the new external-signer path
//! (`try_from_asset_lock_with_bundle_and_signer`) and exercises the
//! version dispatcher in `methods/mod.rs` plus the high-level builder
//! `build_shield_from_asset_lock_transition_with_signer`.
//!
//! The raw-key path (`try_from_asset_lock_with_bundle`) is already
//! covered by existing tests in `v0/mod.rs` and the byte-parity test
//! in `state_transition::mod` pins `sign_with_core_signer` against
//! `sign_by_private_key` — we don't re-derive that contract here.

// `crate::shielded::builder` (the high-level bundle builder these tests drive) only
// exists under `shielded-client`, so this module must require it too — otherwise the
// `--all-targets` feature-unified lib-test target (which enables `state-transition-signing`
// + `core_key_wallet` without `shielded-client`) fails to resolve the builder import.
#![cfg(all(
    test,
    feature = "state-transition-signing",
    feature = "core_key_wallet",
    feature = "shielded-client"
))]

use crate::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use crate::prelude::AssetLockProof;
use crate::shielded::builder::build_shield_from_asset_lock_transition_with_signer;
use crate::shielded::builder::test_helpers::{test_orchard_address, TestProver};
use crate::shielded::builder::ProvedShieldFromAssetLockBundle;
use crate::state_transition::shield_from_asset_lock_transition::methods::ShieldFromAssetLockTransitionMethodsV0;
use crate::state_transition::shield_from_asset_lock_transition::v0::ShieldFromAssetLockTransitionV0;
use crate::state_transition::shield_from_asset_lock_transition::v1::ShieldFromAssetLockTransitionV1;
use crate::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use crate::state_transition::StateTransition;
use crate::ProtocolError;
use dashcore::OutPoint;
use platform_version::version::PlatformVersion;

use async_trait::async_trait;
use dashcore::ecdsa::{EcdsaPublicKey, EcdsaSignature};
use key_wallet::bip32::{DerivationPath, ExtendedPubKey};
use key_wallet::signer::{ExtendedPubKeySigner, Signer as KwSigner, SignerMethod};
use secp256k1::{Message, PublicKey, SecretKey};

/// Fixed-key in-memory `key_wallet::signer::Signer`. Mirrors how a
/// Swift KeychainSigner behaves: derive once, sign atomically. Path
/// is ignored — the wrapper holds exactly one key. Same pattern as
/// the `AddressFundingFromAssetLockTransition` signing test and the
/// byte-parity test in `state_transition::mod`.
#[derive(Debug)]
struct FixedKeySigner {
    secret: SecretKey,
    public: PublicKey,
}

impl FixedKeySigner {
    fn new(seed: [u8; 32]) -> Self {
        let secret = SecretKey::from_secret_bytes(seed).expect("valid secret");
        let public = PublicKey::from_secret_key(&secret);
        Self { secret, public }
    }
}

#[async_trait]
impl KwSigner for FixedKeySigner {
    type Error = String;

    fn supported_methods(&self) -> &[SignerMethod] {
        &[SignerMethod::Digest]
    }

    async fn sign_ecdsa(
        &self,
        _path: &DerivationPath,
        sighash: [u8; 32],
    ) -> Result<(EcdsaSignature, EcdsaPublicKey), Self::Error> {
        let msg = Message::from_digest(sighash);
        Ok((self.secret.sign_ecdsa(msg).into(), self.public.into()))
    }

    async fn public_key(&self, _path: &DerivationPath) -> Result<EcdsaPublicKey, Self::Error> {
        Ok(self.public.into())
    }
}

#[async_trait]
impl ExtendedPubKeySigner for FixedKeySigner {
    async fn extended_public_key(
        &self,
        _path: &DerivationPath,
    ) -> Result<ExtendedPubKey, Self::Error> {
        Err("FixedKeySigner does not derive extended public keys".to_string())
    }
}

fn make_chain_asset_lock_proof() -> AssetLockProof {
    AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 100,
        out_point: OutPoint::from([11u8; 36]),
    })
}

fn extract_v0(state_transition: StateTransition) -> ShieldFromAssetLockTransitionV0 {
    let StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V0(v0)) =
        state_transition
    else {
        panic!("expected ShieldFromAssetLock V0 variant");
    };
    v0
}

fn extract_v1(state_transition: StateTransition) -> ShieldFromAssetLockTransitionV1 {
    let StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(v1)) =
        state_transition
    else {
        panic!("expected ShieldFromAssetLock V1 variant");
    };
    v1
}

#[tokio::test]
async fn try_from_asset_lock_with_bundle_and_signer_produces_recoverable_compact_sig_v0() {
    // Exercises `ShieldFromAssetLockTransitionV0::try_from_asset_lock_with_bundle_and_signer`
    // directly (no version dispatcher). Pins that the outer ECDSA signature
    // produced via `sign_with_core_signer` is 65 bytes (recoverable compact
    // shape), matching the raw-key path that Type 18 uses on storage.
    let asset_lock_proof = make_chain_asset_lock_proof();
    let signer = FixedKeySigner::new([7u8; 32]);
    let path = DerivationPath::default();

    // Bundle fixture values — the trait method doesn't validate the
    // Halo 2 proof or anchor, it only computes signable bytes and
    // signs them, so any fixed-size payload works here. Real bundle
    // construction is covered by the builder-level test below.
    let actions: Vec<crate::shielded::SerializedAction> = vec![];
    let value_balance = 1_000_000u64;
    let anchor = [0u8; 32];
    let proof = vec![];
    let binding_signature = [0u8; 64];

    let st = ShieldFromAssetLockTransitionV0::try_from_asset_lock_with_bundle_and_signer(
        asset_lock_proof,
        &path,
        &signer,
        actions,
        value_balance,
        anchor,
        proof,
        binding_signature,
        None,
        PlatformVersion::latest(),
    )
    .await
    .expect("transition should sign");

    let v0 = extract_v0(st);
    assert_eq!(v0.value_balance, value_balance);
    assert_eq!(
        v0.signature.len(),
        65,
        "asset-lock signature must be 65-byte recoverable compact",
    );
}

#[tokio::test]
async fn try_from_asset_lock_with_bundle_and_signer_via_outer_dispatcher() {
    // Same call but routed through the outer-enum dispatcher in
    // `methods/mod.rs` — pins that the version-routing path lands in
    // the version the protocol version builds: 1 at the latest, 0 at 13.
    let signer = FixedKeySigner::new([7u8; 32]);
    let path = DerivationPath::default();

    let st_13 = ShieldFromAssetLockTransition::try_from_asset_lock_with_bundle_and_signer(
        make_chain_asset_lock_proof(),
        &path,
        &signer,
        vec![],
        500_000,
        [0u8; 32],
        vec![],
        [0u8; 64],
        None,
        PlatformVersion::get(13).expect("protocol version 13"),
    )
    .await
    .expect("outer dispatch should succeed");
    assert_eq!(extract_v0(st_13).value_balance, 500_000);

    let st = ShieldFromAssetLockTransition::try_from_asset_lock_with_bundle_and_signer(
        make_chain_asset_lock_proof(),
        &path,
        &signer,
        vec![],
        500_000,
        [0u8; 32],
        vec![],
        [0u8; 64],
        None,
        PlatformVersion::latest(),
    )
    .await
    .expect("outer dispatch should succeed");

    let v1 = extract_v1(st);
    assert_eq!(v1.value_balance, 500_000);
    assert_eq!(v1.signature.len(), 65);
}

#[tokio::test]
async fn outer_dispatcher_rejects_unknown_serialization_version() {
    // Synthesise a platform-version whose
    // `shield_from_asset_lock_state_transition.default_current_version`
    // is an unknown version (99), and confirm the dispatcher surfaces
    // `UnknownVersionMismatch` instead of silently coercing to a known
    // version, so a future version can't route through the wrong impl
    // without an explicit code change.
    let signer = FixedKeySigner::new([7u8; 32]);
    let path = DerivationPath::default();

    let mut bad_version = PlatformVersion::latest().clone();
    bad_version
        .dpp
        .state_transition_serialization_versions
        .shield_from_asset_lock_state_transition
        .default_current_version = 99;

    let err = ShieldFromAssetLockTransition::try_from_asset_lock_with_bundle_and_signer(
        make_chain_asset_lock_proof(),
        &path,
        &signer,
        vec![],
        1,
        [0u8; 32],
        vec![],
        [0u8; 64],
        None,
        &bad_version,
    )
    .await
    .expect_err("unknown version must be rejected");

    match err {
        crate::ProtocolError::UnknownVersionMismatch {
            method, received, ..
        } => {
            assert!(
                method.contains("ShieldFromAssetLockTransition")
                    && method.contains("try_from_asset_lock_with_bundle_and_signer"),
                "unexpected method: {method}",
            );
            assert_eq!(received, 99);
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[tokio::test]
async fn build_shield_from_asset_lock_transition_with_signer_end_to_end() {
    // Full builder path — constructs a real output-only Orchard
    // bundle (via the TestProver, which builds the proving key on
    // first call) and signs the outer ST with the external signer.
    // This is the codepath the wallet orchestration uses in production.
    let recipient = test_orchard_address();
    let signer = FixedKeySigner::new([7u8; 32]);
    let path = DerivationPath::default();
    let shield_amount = 50_000u64;

    let st = build_shield_from_asset_lock_transition_with_signer(
        &recipient,
        shield_amount,
        make_chain_asset_lock_proof(),
        &path,
        &signer,
        &TestProver,
        [0u8; 36],
        None, // sender_ovk
        None, // surplus_output
        0,    // dummy_outputs
        PlatformVersion::latest(),
    )
    .await
    .expect("builder should succeed");

    let v1 = extract_v1(st);
    assert_eq!(
        v1.value_balance, shield_amount,
        "builder must thread the shield amount into the transition's value_balance",
    );
    assert_eq!(
        v1.signature.len(),
        65,
        "asset-lock signature must be 65-byte recoverable compact",
    );
    assert!(
        !v1.actions.is_empty(),
        "output-only bundle must produce at least one Orchard action",
    );
}

#[tokio::test]
async fn seed_pool_batch_fits_max_state_transition_size() {
    // Through protocol version 15 the pool-seeding batch size
    // (`max_shielded_actions_per_transition`, 6 there) is bounded by the
    // 20 KiB transaction-size limit, not the 16-action consensus cap: the
    // Halo 2 proof grows ~2,681 bytes per action (measured: 2 actions →
    // 8,294 B, 6 → 19,018 B, 7 → 21,699 B, over the limit). Pin the largest
    // seeding batch under `system_limits.max_state_transition_size` so a
    // proof- or action-encoding size change that breaks seeding fails here
    // instead of on a devnet. From protocol version 16 the limit is 65,535 bytes
    // and the batch is the cap's 16 actions, built and measured in
    // `seed_pool_batch_with_an_instant_proof_fits_max_state_transition_size`.
    use crate::serialization::PlatformSerializable;

    assert_eq!(
        crate::shielded::max_shielded_actions_per_transition(PlatformVersion::latest()),
        16,
        "from protocol version 16 the seeding batch is the action cap",
    );

    let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
    let recipient = test_orchard_address();
    let signer = FixedKeySigner::new([7u8; 32]);
    let path = DerivationPath::default();

    let st = build_shield_from_asset_lock_transition_with_signer(
        &recipient,
        50_000u64,
        make_chain_asset_lock_proof(),
        &path,
        &signer,
        &TestProver,
        [0u8; 36],
        None, // sender_ovk
        None, // surplus_output
        5,    // dummy_outputs -> 6 on-wire actions, the seeding batch max
        platform_version,
    )
    .await
    .expect("builder should succeed");

    let bytes = st.serialize_to_bytes().expect("serialize");
    let max = platform_version.system_limits.max_state_transition_size as usize;
    assert!(
        bytes.len() <= max,
        "a 6-action seeding batch must fit max_state_transition_size: {} > {}",
        bytes.len(),
        max,
    );

    assert_eq!(
        crate::shielded::max_shielded_actions_per_transition(platform_version),
        6,
        "the seeding batch is the helper's bound",
    );

    let v1 = extract_v1(st);
    assert_eq!(
        v1.actions.len(),
        6,
        "1 real + 5 dummy outputs must serialize to 6 Orchard actions",
    );
    assert_eq!(
        v1.value_balance, 50_000,
        "dummy outputs are zero-value: value_balance must equal the real amount",
    );
}

/// A signed-looking Instant proof whose funding transaction spends `inputs` P2PKH coins: each
/// input carries a 107-byte unlocking script (a DER signature and a compressed key), and the
/// InstantLock names every input, as Core's does.
fn make_instant_asset_lock_proof_with_signed_inputs(inputs: u32) -> AssetLockProof {
    use crate::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
    use crate::tests::fixtures::{
        instant_asset_lock_is_lock_fixture,
        instant_asset_lock_proof_transaction_fixture_with_inputs,
    };
    use dashcore::ScriptBuf;

    let mut transaction =
        instant_asset_lock_proof_transaction_fixture_with_inputs(None, None, inputs);
    for input in &mut transaction.input {
        input.script_sig = ScriptBuf::from_bytes(vec![0x30; 107]);
    }
    let mut instant_lock = instant_asset_lock_is_lock_fixture(transaction.txid());
    instant_lock.inputs = transaction
        .input
        .iter()
        .map(|input| input.previous_output)
        .collect();
    AssetLockProof::Instant(InstantAssetLockProof::new(instant_lock, transaction, 0))
}

/// An Instant proof serializes the whole funding transaction and its InstantLock, about 184
/// bytes per funding input on top of a Chain proof, so the largest batch a lock can carry
/// shrinks with its inputs: the bound the helper gives for the lock's own proof must build a
/// transition within `max_state_transition_size`, whatever the number of inputs. Each size
/// measured here is of a built, serialized `ShieldFromAssetLock` of 6 actions (1 input:
/// 19,420 B, 7: 20,528 B, 20: 22,920 B, 100: 37,640 B against the 20,480 B limit of protocol
/// versions up to 15, which is where the size binds). Under the 65,535 B limit of protocol
/// version 16 the lock with the most inputs an Instant proof may have still carries the 16
/// actions of the cap.
#[tokio::test]
async fn seed_pool_batch_with_an_instant_proof_fits_max_state_transition_size() {
    use crate::serialization::PlatformSerializable;
    use crate::shielded::builder::test_helpers::{test_orchard_address, TestProver};
    use crate::shielded::max_shield_from_asset_lock_actions;

    let latest = PlatformVersion::latest();
    let most_inputs = u32::from(
        latest
            .dpp
            .state_transitions
            .identities
            .asset_locks
            .max_asset_lock_transaction_inputs,
    );
    let proof = make_instant_asset_lock_proof_with_signed_inputs(most_inputs);
    assert_eq!(max_shield_from_asset_lock_actions(latest, &proof), 16);
    let st = build_shield_from_asset_lock_transition_with_signer(
        &test_orchard_address(),
        50_000u64,
        proof,
        &DerivationPath::default(),
        &FixedKeySigner::new([7u8; 32]),
        &TestProver,
        [0u8; 36],
        None,
        None,
        15,
        latest,
    )
    .await
    .expect("builder should succeed");
    let len = st.serialize_to_bytes().expect("serialize").len() as u64;
    assert!(
        len <= latest.system_limits.max_state_transition_size,
        "{most_inputs} inputs, 16 actions: {len} B"
    );
    assert_eq!(extract_v1(st).actions.len(), 16);

    let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
    let recipient = test_orchard_address();
    let signer = FixedKeySigner::new([7u8; 32]);
    let path = DerivationPath::default();
    let max = platform_version.system_limits.max_state_transition_size as usize;

    let mut batch_by_inputs = Vec::new();
    for inputs in [1u32, 6, 7, 20, 50] {
        let proof = make_instant_asset_lock_proof_with_signed_inputs(inputs);
        let actions = usize::from(max_shield_from_asset_lock_actions(platform_version, &proof));
        assert!(actions >= 2, "{inputs} inputs: {actions} actions");
        batch_by_inputs.push((inputs, actions));
        let st = build_shield_from_asset_lock_transition_with_signer(
            &recipient,
            50_000u64,
            proof,
            &path,
            &signer,
            &TestProver,
            [0u8; 36],
            None,
            None,
            actions - 1,
            platform_version,
        )
        .await
        .expect("builder should succeed");
        let len = st.serialize_to_bytes().expect("serialize").len();
        assert!(
            len <= max,
            "{inputs} inputs, {actions} actions: {len} > {max}"
        );
    }
    // A single-input lock keeps the full batch; a funding transaction with 7 inputs does not
    // fit it any more.
    assert_eq!(batch_by_inputs[0], (1, 6));
    assert!(batch_by_inputs[2].1 < 6, "{batch_by_inputs:?}");
}

#[tokio::test]
async fn should_assemble_a_proved_bundle_around_any_proof_of_its_outpoint() {
    // Proved from the outpoint alone, one bundle wraps a proof of that outpoint, the same proof
    // again and another proof of it. Each assembly signs afresh, so a resubmission never repeats a
    // rejected transition's hash. That an InstantSend and a ChainLock proof of one outpoint bind
    // alike is pinned in `shielded::sighash`.
    let platform_version = PlatformVersion::latest();
    let signer = FixedKeySigner::new([7u8; 32]);
    let path = DerivationPath::default();
    let out_point = OutPoint::from([0x42; 36]);
    let chain_proof_at = |core_chain_locked_height| {
        AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height,
            out_point,
        })
    };

    let proved = ProvedShieldFromAssetLockBundle::prove(
        &test_orchard_address(),
        50_000,
        out_point,
        &TestProver,
        [0u8; 36],
        None,
        0,
        platform_version,
    )
    .expect("proving should succeed");
    let assemble = |proof: AssetLockProof| {
        proved.build_transition_with_signer(proof, &path, &signer, None, platform_version)
    };
    let first = extract_v1(assemble(chain_proof_at(100)).await.expect("assembly"));
    let again = extract_v1(assemble(chain_proof_at(100)).await.expect("re-assembly"));
    let later = extract_v1(assemble(chain_proof_at(200)).await.expect("later proof"));

    for v1 in [&again, &later] {
        assert_eq!(v1.proof, first.proof, "assembly must not re-prove");
        assert_eq!(v1.value_balance, 50_000);
    }
    assert_ne!(first.binding_signature, again.binding_signature);
    assert_ne!(first.signature, again.signature);

    let err = assemble(make_chain_asset_lock_proof())
        .await
        .expect_err("a bundle bound to another outpoint must not be assembled");
    assert!(
        matches!(&err, ProtocolError::ShieldedBuildError(msg)
            if msg.contains("does not match the binding")),
        "unexpected error: {err:?}"
    );
}

#[tokio::test]
async fn should_refuse_another_outpoint_where_the_sighash_binds_nothing() {
    // Protocol 13 predates `credit_pool_bundle_binding`, so the sighash is the same for every
    // lock: only the stored outpoint stops one proved bundle from funding the note twice.
    let platform_version = PlatformVersion::get(13).expect("protocol version 13");
    let signer = FixedKeySigner::new([7u8; 32]);
    let path = DerivationPath::default();
    let out_point = OutPoint::from([0x42; 36]);
    let proved = ProvedShieldFromAssetLockBundle::prove(
        &test_orchard_address(),
        50_000,
        out_point,
        &TestProver,
        [0u8; 36],
        None,
        0,
        platform_version,
    )
    .expect("proving should succeed");
    let assemble = |proof: AssetLockProof| {
        proved.build_transition_with_signer(proof, &path, &signer, None, platform_version)
    };

    let own = AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: 100,
        out_point,
    });
    assert!(proved
        .is_bound_to(&own, platform_version)
        .expect("binding at protocol 13"));
    assert!(!proved
        .is_bound_to(&own, PlatformVersion::latest())
        .expect("binding at the latest version"));
    assemble(own.clone())
        .await
        .expect("a proof of its own outpoint assembles");
    // A version that binds the outpoint verifies against another sighash than the one the bundle
    // was signed for, even around the bundle's own outpoint.
    let err = proved
        .build_transition_with_signer(own, &path, &signer, None, PlatformVersion::latest())
        .await
        .expect_err("a bundle proved before the binding must not assemble after it");
    assert!(
        matches!(&err, ProtocolError::ShieldedBuildError(msg)
            if msg.contains("does not match the binding")),
        "unexpected error: {err:?}"
    );
    let err = assemble(make_chain_asset_lock_proof())
        .await
        .expect_err("a bundle proved for another outpoint must not be assembled");
    assert!(
        matches!(&err, ProtocolError::ShieldedBuildError(msg)
            if msg.contains("does not match the binding")),
        "unexpected error: {err:?}"
    );
}
