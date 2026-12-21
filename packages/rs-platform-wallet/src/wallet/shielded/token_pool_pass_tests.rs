//! A sync pass scans the watched token pools even when its credit pool scan does not complete.

use crate::test_support::prelude::*;

use dash_sdk::Sdk;
use drive_proof_verifier::types::{
    ShieldedEncryptedNote, ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery,
    TokenShieldedEncryptedNotesQuery,
};
use tokio::runtime::Handle;
use tokio::task::unconstrained;
use tokio_util::sync::CancellationToken;

use super::cancelled_scan_tests::{coordinator_over, note_to, opaque_note, WALLET};
use super::keys::AccountViewingKeys;
use super::token_pool::{ShieldedTokenPoolWatch, TokenPoolNoteSource};
use super::{NetworkShieldedCoordinator, SubwalletId};
use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};
use crate::manager::shielded_sync::WalletShieldedOutcome;

const TOKEN_VALUE: u64 = 40;
const HEIGHT: u64 = 815_194;

fn watch() -> ShieldedTokenPoolWatch {
    ShieldedTokenPoolWatch {
        token_id: Identifier::new([0x5a; 32]),
        data_contract_id: Identifier::new([0x5b; 32]),
        token_contract_position: 0,
    }
}

/// A mock SDK whose token pool holds one note to `keys`, and whose credit pool answers
/// `credit_chunks` (one entry per fetched range, from the start) or nothing at all.
async fn pools(
    keys: &AccountViewingKeys,
    credit_chunks: Option<&[Vec<ShieldedEncryptedNote>]>,
) -> Arc<Sdk> {
    let mut sdk = Sdk::new_mock();
    sdk.mock().set_response_height(HEIGHT);
    let capacity = sdk.token_pool_chunk_capacity();
    sdk.mock()
        .expect_fetch(
            TokenShieldedEncryptedNotesQuery {
                token_id: watch().token_id,
                start_index: 0,
                count: capacity,
            },
            Some(ShieldedEncryptedNotes {
                notes: vec![note_to(keys.default_address, TOKEN_VALUE)],
                total_count: 1,
            }),
        )
        .await
        .unwrap();
    if let Some(chunks) = credit_chunks {
        let range = 2048
            * u64::from(
                sdk.version()
                    .drive_abci
                    .query
                    .shielded_queries
                    .max_query_chunks,
            );
        let total_count = range * (chunks.len() as u64 - 1) + 1;
        for chunk in 0..64u64 {
            sdk.mock()
                .expect_fetch(
                    ShieldedEncryptedNotesQuery {
                        start_index: range * chunk,
                        count: range as u32,
                    },
                    Some(ShieldedEncryptedNotes {
                        notes: chunks.get(chunk as usize).cloned().unwrap_or_default(),
                        total_count,
                    }),
                )
                .await
                .unwrap();
        }
    }
    Arc::new(sdk)
}

async fn watched_coordinator(
    sdk: Arc<Sdk>,
    keys: &AccountViewingKeys,
) -> NetworkShieldedCoordinator {
    let (coordinator, _host) = coordinator_over(sdk, keys).await;
    coordinator
        .record_token_pool_watch(WALLET, watch())
        .await
        .unwrap();
    coordinator
}

async fn assert_token_pool_scanned(coordinator: &NetworkShieldedCoordinator, case: &str) {
    let rows = coordinator.token_pool_balances(WALLET).await.unwrap();
    assert_eq!(rows.len(), 1, "{case}: {rows:?}");
    let row = &rows[0];
    assert_eq!(row.balance, TOKEN_VALUE, "{case}: {row:?}");
    assert_eq!(row.unspent_note_count, 1, "{case}: {row:?}");
    assert_eq!(row.scanned_note_count, Some(1), "{case}: {row:?}");
    assert_eq!(row.scanned_height, Some(HEIGHT), "{case}: {row:?}");
    assert_eq!(row.last_error, None, "{case}: {row:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_scan_the_token_pools_in_a_pass_whose_credit_pool_read_fails() {
    let keys = fixtures::orchard_keys(&[42; 64], 0).viewing_keys();
    let coordinator = watched_coordinator(pools(&keys, None).await, &keys).await;

    let summary = coordinator.sync(true, &CancellationToken::new()).await;

    assert_matches!(
        summary.wallet_results.get(&WALLET),
        Some(WalletShieldedOutcome::Err(_)),
        "the credit pool read fails: {summary:?}"
    );
    assert_token_pool_scanned(&coordinator, "credit pool read failed").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_scan_the_token_pools_in_a_pass_whose_credit_scan_stops_at_a_gap() {
    let keys = fixtures::orchard_keys(&[42; 64], 0).viewing_keys();
    // The first range ends short of the second one, which already holds a note: the credit scan
    // stops at the gap between them and publishes nothing.
    let credit = [vec![opaque_note(0)], vec![opaque_note(1)]];
    let coordinator = watched_coordinator(pools(&keys, Some(&credit)).await, &keys).await;

    let summary = coordinator.sync(true, &CancellationToken::new()).await;

    assert!(
        summary.wallet_results.is_empty() && summary.sync_unix_seconds == 0,
        "the credit scan stops at the gap: {summary:?}"
    );
    assert_token_pool_scanned(&coordinator, "credit scan stopped at a gap").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_scan_the_token_pools_in_a_pass_superseded_too_often() {
    let keys = fixtures::orchard_keys(&[42; 64], 0).viewing_keys();
    let credit = [vec![opaque_note(0)]];
    let coordinator = Arc::new(watched_coordinator(pools(&keys, Some(&credit)).await, &keys).await);
    // Each credit batch restores the wallet, which supersedes the scan, until the pass gives up.
    let weak = Arc::downgrade(&coordinator);
    coordinator.install_tree_progress_handler(Some(Arc::new(move |_, _| {
        let Some(coordinator) = weak.upgrade() else {
            return;
        };
        let start = ShieldedSyncStartState {
            per_subwallet: BTreeMap::from([(
                SubwalletId::new(WALLET, 0),
                ShieldedSubwalletStartState {
                    has_sync_state: true,
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        tokio::task::block_in_place(|| {
            Handle::current().block_on(unconstrained(
                coordinator.restore_for_wallet(WALLET, &start),
            ))
        })
        .unwrap();
    })));

    let summary = coordinator.sync(true, &CancellationToken::new()).await;

    assert_matches!(
        summary.wallet_results.get(&WALLET),
        Some(WalletShieldedOutcome::Err(message)) if message.contains("superseded"),
        "the credit scan is superseded too often: {summary:?}"
    );
    assert_token_pool_scanned(&coordinator, "credit scan superseded too often").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_scan_the_token_pools_in_a_pass_cancelled_during_its_credit_scan() {
    let keys = fixtures::orchard_keys(&[42; 64], 0).viewing_keys();
    let credit = [vec![opaque_note(0)]];
    let coordinator = watched_coordinator(pools(&keys, Some(&credit)).await, &keys).await;
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    coordinator.install_tree_progress_handler(Some(Arc::new(move |_, _| stop.cancel())));

    let summary = coordinator.sync(true, &cancel).await;

    assert!(
        summary.wallet_results.is_empty() && summary.sync_unix_seconds == 0,
        "the pass is cut short: {summary:?}"
    );
    let rows = coordinator.token_pool_balances(WALLET).await.unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].scanned_height, None, "{rows:?}");
}
