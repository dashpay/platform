//! SH-004 — `shielded_balances` reflects a shielded note only after a
//! coordinator sync.
//! Spec: `tests/e2e/TEST_SPEC.md` §3 "### Shielded (SH)" → SH-004.
//! Priority: P1.
//!
//! Pins that balances read from the LOCAL store, not a live chain query:
//! before `coordinator.sync` the on-chain note is invisible; after a
//! forced sync it appears exactly. A private coordinator and store keep
//! concurrent cases' syncs from scanning this wallet's note early.
//!
//! Expected outcome: PASS.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::framework::prelude::*;
use crate::framework::shielded::{
    new_file_backed_coordinator, shielded_prover, teardown_sweep_shielded, ShieldedHandle,
};
use crate::framework::wait::{
    wait_for_address_balance_chain_confirmed_n, CHAIN_CONFIRMED_CONSECUTIVE_SUCCESSES,
};

const FUNDING_CREDITS: u64 = 1_200_000_000;
const SHIELD_AMOUNT: u64 = 50_000_000;
const STEP_TIMEOUT: Duration = Duration::from_secs(60);

#[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 12)]
#[ignore = "live network: needs tests/.env and a funded bank wallet; run with --ignored"]
async fn sh_004_balance_after_sync() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,platform_wallet=debug".into()),
        )
        .with_test_writer()
        .try_init();

    let s = setup().await.expect("e2e setup failed");
    let prover = shielded_prover();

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

    // Only this case may sync the store whose pre-sync balance we assert.
    let coordinator = new_file_backed_coordinator(&s.test_wallet, &s.ctx.workdir)
        .await
        .expect("private coordinator");
    s.test_wallet
        .platform_wallet()
        .bind_shielded(&s.test_wallet.seed_bytes(), &[0], &coordinator)
        .await
        .expect("bind_shielded");
    let handle = ShieldedHandle::new(&s.test_wallet, coordinator, vec![0]);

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

    // BEFORE any sync: the note is on-chain but not scanned into the
    // local store, so the balance map must not yet include it.
    let pre = handle
        .balances(&s.test_wallet)
        .await
        .expect("pre-sync shielded_balances");
    assert_eq!(
        pre.get(&0).copied().unwrap_or(0),
        0,
        "shielded_balances must read from the local store: account 0 must be absent / 0 \
         before coordinator.sync; observed {:?}",
        pre.get(&0)
    );

    // Drive forced syncs until the note is scanned in, then assert the
    // exact value (not just "non-empty").
    let deadline = std::time::Instant::now() + STEP_TIMEOUT;
    let post = loop {
        handle.sync().await;
        let bal = handle
            .balances(&s.test_wallet)
            .await
            .expect("post-sync shielded_balances");
        if bal.get(&0).copied().unwrap_or(0) >= SHIELD_AMOUNT {
            break bal;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "shielded note never scanned into the local store within {STEP_TIMEOUT:?}"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    assert_eq!(
        post,
        BTreeMap::from([(0, SHIELD_AMOUNT)]),
        "post-sync shielded_balances must equal {{0: {SHIELD_AMOUNT}}} exactly; observed {post:?}"
    );

    let bank_addr = s
        .ctx
        .bank()
        .primary_receive_address()
        .to_bech32m_string(s.ctx.bank().network());
    teardown_sweep_shielded(&s.test_wallet, &handle, &bank_addr).await;
    s.teardown().await.expect("teardown");
}
