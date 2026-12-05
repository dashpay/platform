//! SH-027 — ADVERSARIAL: malformed note serde (note_data ≠ 115 bytes or
//! invalid field encodings) — error SAFELY, no panic.
//! Spec: `tests/e2e/TEST_SPEC.md` §3 → SH-027. Priority: P1. HIGH-if-fails
//! (panic = host DoS; silent corruption = fund loss).
//!
//! Attack: seed the store with a `ShieldedNote` whose `note_data` is
//! truncated (114 B), oversized (116 B), empty, and bit-corrupted, then
//! drive the spend path that calls `extract_spends_and_anchor` →
//! `deserialize_note` (strict `SERIALIZED_NOTE_LEN = 115`). Two more
//! probes corrupt one field of an otherwise well-formed note: a
//! non-canonical rho, and an invalid stored commitment (cmx).
//!
//! Correct behavior: every malformed note returns a typed
//! `ShieldedBuildError` before any witness or proof — NEVER a panic,
//! NEVER a silently-truncated note in a built bundle. The control note
//! (no corruption) passes both checks and stops at the in-memory store's
//! witness limitation.
//!
//! Not covered: that the on-wire nullifier ignores the stored nullifier
//! metadata. Observing it needs a built, unbroadcast transition, which the
//! public API does not expose.
//!
//! This case is ACHIEVABLE without a production-seam change: the
//! `ShieldedStore` trait (`save_note` + `append_commitment`) is public,
//! so `seed_malformed_note` injects the bad note and `operations::unshield`
//! drives the deserialize path against an in-memory store.

#![cfg(feature = "shielded")]

use platform_wallet::error::PlatformWalletError;
use platform_wallet::wallet::shielded::{
    operations, OrchardKeySet, RecordedAnchorCache, SubwalletId,
};

use crate::framework::prelude::*;
use crate::framework::shielded::{
    adversarial_enabled, in_memory_store, seed_malformed_note, shielded_prover, valid_stored_note,
    NOTE_RHO_LAST_BYTE,
};

/// All-ones payloads: wrong lengths plus invalid field encodings at 115 bytes.
const PAYLOAD_LENGTHS: &[usize] = &[0, 1, 114, 115, 116, 200];

/// Large enough that note selection picks the seeded note.
const NOTE_VALUE: u64 = 1_120_000_000;

/// Whether a probe's spend attempt failed the way it must.
type ExpectedOutcome = fn(&Result<(), PlatformWalletError>) -> bool;

#[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 12)]
#[ignore = "live network: needs tests/.env and a funded bank wallet; run with --ignored"]
async fn sh_027_malformed_note_serde() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,platform_wallet=debug".into()),
        )
        .with_test_writer()
        .try_init();

    if !adversarial_enabled() {
        tracing::info!(
            target: "platform_wallet::e2e::cases::sh_027",
            "PLATFORM_WALLET_E2E_SHIELDED_ADVERSARIAL set to a falsy value — abuse case opted out (no-op pass)"
        );
        return;
    }

    let s = setup().await.expect("e2e setup failed");
    let prover = shielded_prover();
    let pw = s.test_wallet.platform_wallet();
    let wallet_id = pw.wallet_id();
    let network = pw.sdk().network;
    let keyset =
        OrchardKeySet::from_seed(&s.test_wallet.seed_bytes(), network, 0).expect("derive keyset");
    let id = SubwalletId::new(wallet_id, 0);

    let addr_dst = s
        .test_wallet
        .next_unused_address()
        .await
        .expect("derive addr_dst");

    for &len in PAYLOAD_LENGTHS {
        // Fresh store per length so a prior malformed note can't mask the
        // next. The note value is large so note-selection picks it and
        // the deserialize path is reached.
        let store = in_memory_store();
        seed_malformed_note(
            &store,
            id,
            NOTE_VALUE,
            vec![0xFFu8; len],
            [0x11; 32],
            [0x22; 32],
        )
        .await
        .expect("seed malformed note");

        // 115 all-ones bytes also has an invalid recipient/rho; all probes
        // must reach deserialization, before the in-memory witness limitation.
        let result = operations::unshield(
            &pw.sdk_arc(),
            &store,
            &RecordedAnchorCache::new(),
            None,
            wallet_id,
            &keyset,
            0,
            &addr_dst,
            10_000_000,
            &prover,
        )
        .await;

        assert!(
            matches!(&result, Err(PlatformWalletError::ShieldedBuildError(message))
            if message == "Failed to deserialize note at position 0"),
            "malformed {len}-byte note must reach deserialization: {result:?}"
        );
    }

    // One-field corruptions of a well-formed note for this wallet, plus the
    // uncorrupted control.
    let (note_data, cmx) = valid_stored_note(keyset.address_at(0), NOTE_VALUE);
    let mut bad_rho = note_data.clone();
    bad_rho[NOTE_RHO_LAST_BYTE] ^= 0x80;
    let probes: [(&str, Vec<u8>, [u8; 32], ExpectedOutcome); 3] = [
        ("non-canonical rho", bad_rho, cmx, |result| {
            matches!(result, Err(PlatformWalletError::ShieldedBuildError(message))
                if message == "Failed to deserialize note at position 0")
        }),
        (
            "invalid stored cmx",
            note_data.clone(),
            [0xFF; 32],
            |result| {
                matches!(result, Err(PlatformWalletError::ShieldedBuildError(message))
                if message == "invalid stored cmx for note at position 0")
            },
        ),
        // Past both checks: the in-memory store cannot witness the note.
        ("control", note_data, cmx, |result| {
            matches!(result, Err(PlatformWalletError::ShieldedStoreError(_)))
        }),
    ];
    for (label, data, stored_cmx, expected) in probes {
        let store = in_memory_store();
        seed_malformed_note(&store, id, NOTE_VALUE, data, stored_cmx, [0x22; 32])
            .await
            .expect("seed probe note");
        let result = operations::unshield(
            &pw.sdk_arc(),
            &store,
            &RecordedAnchorCache::new(),
            None,
            wallet_id,
            &keyset,
            0,
            &addr_dst,
            10_000_000,
            &prover,
        )
        .await;
        assert!(expected(&result), "{label} probe: {result:?}");
    }

    s.teardown().await.expect("teardown");
}
