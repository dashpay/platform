//! SH-025 — ADVERSARIAL: forged/tampered Halo-2 proof — verifier MUST
//! reject [INJECT].
//! Spec: `tests/e2e/TEST_SPEC.md` §3 → SH-025. Priority: P0
//! (consensus-critical). CRITICAL-if-it-fails (total break of shielded
//! soundness).
//!
//! Attack: build a VALID Type-17 unshield via the production capture seam
//! (`operations::build_unshield_st`), then corrupt `SerializedBundle.proof`
//! (bit-flip, zero, truncation, substitution) and broadcast via `broadcast_raw`,
//! bypassing
//! the guarded wallet method. The proof is bound to the public inputs
//! (anchor, nullifiers, value_balance, cmx), so any mutation must fail
//! Orchard proof verification at the backend.
//!
//! RED if the backend accepts a tampered proof.

#![cfg(feature = "shielded")]

use std::time::Duration;

use dpp::state_transition::unshield_transition::UnshieldTransition;
use dpp::state_transition::StateTransition;

use crate::framework::prelude::*;
use crate::framework::shielded::{
    adversarial_enabled, assert_adv_rejected, bind_shielded, broadcast_raw, capture_unshield_st,
    mutate_serialized_bundle, shielded_prover, teardown_sweep_shielded, wait_for_shielded_balance,
    BundleField, BundleMutation,
};
use crate::framework::wait::{
    wait_for_address_balance_chain_confirmed_n, CHAIN_CONFIRMED_CONSECUTIVE_SUCCESSES,
};

// Four mutations plus one donor proof each need a separate funded note.
const FUNDING_CREDITS: u64 = 2_900_000_000;
const SHIELD_AMOUNT: u64 = 200_000_000;
const UNSHIELD_AMOUNT: u64 = 20_000_000;
const NUM_NOTES: u64 = 5;
const STEP_TIMEOUT: Duration = Duration::from_secs(60);
/// Consensus commit needs block production + proof — longer than a per-step gate.
const COMMIT_TIMEOUT: Duration = Duration::from_secs(120);

#[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 12)]
#[ignore = "live network: needs tests/.env and a funded bank wallet; run with --ignored"]
async fn sh_025_forged_proof() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,platform_wallet=debug".into()),
        )
        .with_test_writer()
        .try_init();

    if !adversarial_enabled() {
        tracing::info!(
            target: "platform_wallet::e2e::cases::sh_025",
            "PLATFORM_WALLET_E2E_SHIELDED_ADVERSARIAL set to a falsy value — abuse case opted out (no-op pass)"
        );
        return;
    }

    let s = setup().await.expect("e2e setup failed");
    let prover = shielded_prover();
    let handle = bind_shielded(&s.test_wallet, &[0], &s.ctx.workdir)
        .await
        .expect("bind_shielded");

    let addr_1 = s
        .test_wallet
        .next_unused_address()
        .await
        .expect("derive addr_1");
    s.ctx
        .bank()
        .fund_address(&addr_1, FUNDING_CREDITS)
        .await
        .expect("bank.fund_address");
    wait_for_address_balance_chain_confirmed_n(
        s.ctx.sdk(),
        &addr_1,
        FUNDING_CREDITS,
        CHAIN_CONFIRMED_CONSECUTIVE_SUCCESSES,
        STEP_TIMEOUT,
    )
    .await
    .expect("addr_1 funding never observed");
    s.test_wallet
        .sync_balances()
        .await
        .expect("pre-shield sync");
    // One note per probe: `capture_unshield_st` reserves a note and never
    // releases it, so a single note would starve the second probe.
    for _ in 0..NUM_NOTES {
        s.test_wallet
            .platform_wallet()
            .shielded_shield_from_account(
                &handle.coordinator,
                0,
                0,
                SHIELD_AMOUNT,
                s.test_wallet.address_signer(),
                prover,
            )
            .await
            .expect("shield_from_account");
    }
    wait_for_shielded_balance(
        &s.test_wallet,
        &handle,
        0,
        SHIELD_AMOUNT * NUM_NOTES,
        STEP_TIMEOUT,
    )
    .await
    .expect("shielded balance never reached the probe-note total");

    let dst = s.test_wallet.next_unused_address().await.expect("dst");

    // For each proof mutation: capture a fresh valid unshield, tamper the
    // proof, broadcast raw. Each must be rejected by the backend.
    let donor = capture_unshield_st(&s.test_wallet, &handle, 0, &dst, UNSHIELD_AMOUNT)
        .await
        .expect("capture proof from a distinct note");
    let StateTransition::Unshield(UnshieldTransition::V0(donor)) = donor else {
        panic!("expected unshield donor")
    };
    for (label, mutation) in [
        ("flip", BundleMutation::FlipByte(0)),
        ("zero", BundleMutation::Zero),
        ("truncated", BundleMutation::Overwrite(vec![0; 32])),
        ("substituted", BundleMutation::Overwrite(donor.proof)),
    ] {
        let mut st = capture_unshield_st(&s.test_wallet, &handle, 0, &dst, UNSHIELD_AMOUNT)
            .await
            .expect("capture valid unshield ST");
        mutate_serialized_bundle(&mut st, BundleField::Proof, &mutation).expect("tamper proof");
        let result = broadcast_raw(s.ctx.sdk(), &st).await;
        let probe = format!("SH-025/{label}");
        assert_adv_rejected(s.ctx.sdk(), &probe, &result, &st, COMMIT_TIMEOUT, &[40902]).await;
        tracing::info!(
            target: "platform_wallet::e2e::cases::sh_025",
            label,
            "tampered proof correctly rejected by backend"
        );
    }

    let bank_addr = s
        .ctx
        .bank()
        .primary_receive_address()
        .to_bech32m_string(s.ctx.bank().network());
    teardown_sweep_shielded(&s.test_wallet, &handle, &bank_addr).await;
    s.teardown().await.expect("teardown");
}
