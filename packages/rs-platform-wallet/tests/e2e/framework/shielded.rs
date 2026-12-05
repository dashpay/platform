//! Wave H — shielded (Orchard) e2e harness.
//!
//! Spec: `tests/e2e/TEST_SPEC.md` §4 "Wave H — Shielded (Orchard)
//! harness extensions" and §3 "### Shielded (SH)".
//!
//! Everything here is gated behind `#[cfg(feature = "shielded")]`; the
//! SH cases compile only under `--features shielded` (the `e2e` feature
//! pulls `shielded` in). The cost center is the Halo-2 prover — see
//! [`shielded_prover`].
//!
//! # Per-test isolation model
//!
//! The production `PlatformWalletManager` holds ONE coordinator per
//! network and `configure_shielded` refuses to repoint, so the harness
//! does NOT route through it. Instead [`bind_shielded`] routes every
//! case through ONE process-shared [`NetworkShieldedCoordinator`] over a
//! single persisted SQLite tree (see [`shared_coordinator`]). The
//! commitment tree is chain-wide — identical for every wallet on the
//! network — so sharing it is sharing a cache of public chain data, not
//! wallet state. Per-case isolation is preserved by `SubwalletId =
//! (wallet_id, account_index)` scoping: each case mints a fresh seed, so
//! its notes / spent-marks / watermarks never bleed into another case's.
//!
//! Fresh accounts start scanning at watermark 0. The shared tree saves
//! repeated appends, but its local size does not establish scan coverage
//! for an account and must not seed that account's watermark.
//!
//! [`new_file_backed_coordinator`] still mints a private per-call tree
//! for cases that need a controlled, isolated tree (including SH-004's
//! pre-sync balance assertion and SH-007's bind-ordering hook); they do
//! not benefit from the shared tree but keep the rest of the suite's win.
//!
//! # Adversarial injection hooks (SH-020..SH-035 — follow-up wave)
//!
//! The functional cases (SH-001..SH-019) call the guarded
//! `PlatformWallet::shielded_*` methods. The adversarial cases bypass
//! those guards to reach Drive's validation directly; the seams they
//! need ([`capture_unshield_st`], [`broadcast_raw`],
//! [`mutate_serialized_bundle`], …) live here and
//! are gated behind [`adversarial_enabled`] so a stray malformed
//! broadcast can't pollute a normal functional run.

#![cfg(feature = "shielded")]

use std::sync::Arc;
use std::time::Duration;

use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
use dash_sdk::query_types::ShieldedAnchors;
use dpp::address_funds::OrchardAddress;
use dpp::consensus::codes::ErrorWithCode;
use dpp::shielded::builder::{
    build_shield_from_asset_lock_transition, build_unshield_transition, OrchardProver,
    SpendableNote,
};
use grovedb_commitment_tree::{
    Anchor, ExtractedNoteCommitment, Note, NoteValue, PaymentAddress, ProvingKey, RandomSeed, Rho,
    SpendAuthorizingKey, SpendingKey,
};
use platform_wallet::error::PlatformWalletError;
use platform_wallet::manager::shielded_sync::WalletShieldedOutcome;
use platform_wallet::wallet::shielded::{
    AccountViewingKeys, CachedOrchardProver, FileBackedShieldedStore, InMemoryShieldedStore,
    NetworkShieldedCoordinator, OrchardKeySet, ShieldedNote, ShieldedStore, SubwalletId,
};

use super::registry::WalletSeedHash;
use super::wallet_factory::TestWallet;
use super::{FrameworkError, FrameworkResult};

/// Env gate for the adversarial / abuse cases (SH-020..SH-035). The
/// hooks below broadcast malformed transitions and assert the backend
/// rejects them — that IS the deliverable, so the abuse pass runs by
/// DEFAULT. Set this to a falsy value (`0`/`false`/`no`/`off`) to opt
/// out (e.g. to keep a smoke run from spending the extra proof time).
pub const ADVERSARIAL_GATE_ENV: &str = "PLATFORM_WALLET_E2E_SHIELDED_ADVERSARIAL";

/// Whether the adversarial abuse pass runs this run. Enabled by default;
/// only an explicit falsy value (`0`/`false`/`no`/`off`, case-insensitive)
/// disables it. Any other value (including unset) keeps it on.
pub fn adversarial_enabled() -> bool {
    !matches!(
        std::env::var(ADVERSARIAL_GATE_ENV)
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "0" | "false" | "no" | "off"
    )
}

/// Process-wide warmed Orchard prover.
///
/// [`CachedOrchardProver`] is zero-sized — the expensive Halo-2
/// [`ProvingKey`] lives in a `OnceLock` inside the prover module, so a
/// single [`CachedOrchardProver::warm_up`] builds it once for the whole
/// process and every SH case borrows `&CachedOrchardProver` cheaply.
///
/// First call blocks ~30 s building the key; subsequent calls are
/// instant. Returns a `'static` handle so callers can pass
/// `&shielded_prover()` straight to the `shielded_*` methods (the
/// `OrchardProver` impl is on `&CachedOrchardProver`).
pub fn shielded_prover() -> &'static CachedOrchardProver {
    static PROVER: CachedOrchardProver = CachedOrchardProver;
    PROVER.warm_up();
    &PROVER
}

/// Handle returned by [`bind_shielded`]: the per-test coordinator plus
/// the bound account list, so the test can drive `sync(true)` and read
/// balances without re-deriving anything.
pub struct ShieldedHandle {
    /// Coordinator backing this case. For [`bind_shielded`] this is the
    /// process-shared coordinator (one persisted tree across the suite);
    /// Cases needing exclusive control of sync build a private one via
    /// [`new_file_backed_coordinator`] and wrap it themselves.
    pub coordinator: Arc<NetworkShieldedCoordinator>,
    /// ZIP-32 account indices bound on the wallet, ascending.
    pub accounts: Vec<u32>,
    /// The bound wallet, whose outcome decides whether a pass succeeded.
    wallet_id: WalletSeedHash,
}

impl ShieldedHandle {
    /// Handle for `wallet`, already bound on `coordinator`.
    pub fn new(
        wallet: &TestWallet,
        coordinator: Arc<NetworkShieldedCoordinator>,
        accounts: Vec<u32>,
    ) -> Self {
        Self {
            coordinator,
            accounts,
            wallet_id: wallet.id(),
        }
    }

    /// Force a sync pass so on-chain notes are scanned into the store.
    /// `force=true` bypasses the coordinator's caught-up cooldown.
    ///
    /// Panics on any sync failure.
    pub async fn sync(&self) {
        self.try_sync().await.expect("shielded sync must succeed");
    }

    /// Preserve recoverable failures for best-effort teardown only.
    ///
    /// Succeeds only when the pass completed and scanned this handle's
    /// wallet: a pass over an empty registry, or one that skipped the
    /// wallet, proves nothing about its notes.
    async fn try_sync(&self) -> FrameworkResult<()> {
        let summary = self
            .coordinator
            .sync(true, &tokio_util::sync::CancellationToken::new())
            .await;
        // A pass cut short (a gap between fetched ranges) returns the empty
        // summary with a zero timestamp: nothing was published.
        if summary.sync_unix_seconds == 0 {
            return Err(FrameworkError::Wallet(
                "shielded sync pass did not complete".into(),
            ));
        }
        for (wallet_id, outcome) in &summary.wallet_results {
            if let WalletShieldedOutcome::Err(message) = outcome {
                return Err(FrameworkError::Wallet(format!(
                    "shielded sync failed for {wallet_id:?}: {message}"
                )));
            }
        }
        match summary.wallet_results.get(&self.wallet_id) {
            Some(WalletShieldedOutcome::Ok(wallet)) if !wallet.is_cooldown_skip => Ok(()),
            other => Err(FrameworkError::Wallet(format!(
                "forced shielded sync did not scan wallet {}: {other:?}",
                hex::encode(self.wallet_id)
            ))),
        }
    }

    /// This wallet's per-account unspent shielded balances.
    pub async fn balances(
        &self,
        wallet: &TestWallet,
    ) -> FrameworkResult<std::collections::BTreeMap<u32, u64>> {
        wallet
            .platform_wallet()
            .shielded_balances(&self.coordinator)
            .await
            .map_err(|e| FrameworkError::Wallet(format!("shielded_balances: {e}")))
    }
}

/// Bind `accounts` on the wallet's shielded sub-wallet, routed through
/// the process-shared coordinator.
///
/// Cases using this helper (rather than
/// [`new_file_backed_coordinator`] for a controlled private tree) share
/// ONE [`NetworkShieldedCoordinator`] over ONE persisted SQLite tree
/// (see [`shared_coordinator`]). The first case pays the full ~1M-note
/// Orchard scan into that tree. Fresh accounts still scan from 0: local
/// tree size can exceed scanned chain positions, so using it as a
/// watermark could skip the account's own notes. Only sync advances
/// scan coverage; the shared tree avoids repeated appends, not re-fetches.
///
/// Per-case isolation holds because notes / spent-marks / watermarks are
/// `SubwalletId`-scoped and each case uses a distinct (fresh-seed)
/// `wallet_id`. Sync timing is NOT isolated: any case's sync scans every
/// registered subwallet. A case asserting an on-chain note is absent
/// before its own sync must use [`new_file_backed_coordinator`].
///
/// Errors: [`FrameworkError::Wallet`] for coordinator or binding failures.
pub async fn bind_shielded(
    wallet: &TestWallet,
    accounts: &[u32],
    workdir: &std::path::Path,
) -> FrameworkResult<ShieldedHandle> {
    let coordinator = shared_coordinator(wallet, workdir).await?;
    let seed = wallet.seed_bytes();
    wallet
        .platform_wallet()
        .bind_shielded(&seed, accounts, &coordinator)
        .await
        .map_err(|e| FrameworkError::Wallet(format!("bind_shielded: {e}")))?;

    Ok(ShieldedHandle::new(wallet, coordinator, accounts.to_vec()))
}

/// The one process-shared coordinator, lazily built on the first
/// [`bind_shielded`]. Module-scoped (not a fn-local static) so
/// [`unregister_shared_coordinator`] can peek it on teardown without
/// re-deriving it from a wallet.
static SHARED_COORDINATOR: tokio::sync::OnceCell<Arc<NetworkShieldedCoordinator>> =
    tokio::sync::OnceCell::const_new();

/// Process-shared coordinator over ONE persisted commitment-tree SQLite
/// file for the whole suite — the speedup's single most important seam.
///
/// Built lazily on the first [`bind_shielded`] from the shared SDK and a
/// single deterministic path `<workdir>/shielded/shared_tree_<network>.sqlite`.
/// Every case routes through the SAME `Arc<RwLock<FileBackedShieldedStore>>`
/// the coordinator owns, so there is exactly one SQLite handle (no
/// cross-handle WAL contention) and one persisted tree whose `tree_size`
/// carries the full ~1M-leaf scan forward across cases.
///
/// Shared by parallel cases within one process/network/workdir. Sync and
/// proof timing are not isolated; cases needing that use a private coordinator.
async fn shared_coordinator(
    wallet: &TestWallet,
    workdir: &std::path::Path,
) -> FrameworkResult<Arc<NetworkShieldedCoordinator>> {
    let pw = wallet.platform_wallet();
    let network = pw.sdk().network;
    let dir = workdir.join("shielded");
    let sdk = pw.sdk_arc();
    SHARED_COORDINATOR
        .get_or_try_init(|| async {
            std::fs::create_dir_all(&dir).map_err(|e| {
                FrameworkError::Io(format!("create shielded dir {}: {e}", dir.display()))
            })?;
            let db_path = dir.join(format!("shared_tree_{network}.sqlite"));
            let store = FileBackedShieldedStore::open_path(&db_path, 100)
                .map_err(|e| FrameworkError::Wallet(format!("open shared shielded store: {e}")))?;
            Ok(Arc::new(NetworkShieldedCoordinator::new(
                sdk, network, db_path, store,
            )))
        })
        .await
        .cloned()
}

/// Unregister `wallet_id` from the process-shared coordinator, bounding
/// its registry as cases complete. No-op when the shared coordinator was
/// never built (e.g. a non-shielded case, or SH-004/SH-007 which use a
/// private tree). Idempotent: a second call (or a wallet that never bound
/// on the shared coordinator) is a clean no-op, so it is safe to call
/// from both [`teardown_sweep_shielded`] and the universal guard teardown.
///
/// Purges only the wallet's per-subwallet state (notes, spent marks,
/// watermarks); the chain-wide commitment tree is left intact for the
/// next case.
pub async fn unregister_shared_coordinator(wallet_id: [u8; 32]) {
    if let Some(coordinator) = SHARED_COORDINATOR.get() {
        coordinator.unregister_wallet(wallet_id).await;
    }
}

/// Construct a PRIVATE per-call FileBacked coordinator over a fresh
/// SQLite path WITHOUT binding. Use this when a case needs exclusive
/// control of sync timing or tree contents, such as SH-004's pre-sync
/// balance assertion and SH-007's bind-ordering hook. Other cases keep
/// the shared-tree speedup via [`bind_shielded`].
pub async fn new_file_backed_coordinator(
    wallet: &TestWallet,
    workdir: &std::path::Path,
) -> FrameworkResult<Arc<NetworkShieldedCoordinator>> {
    let dir = workdir.join("shielded");
    std::fs::create_dir_all(&dir)
        .map_err(|e| FrameworkError::Io(format!("create shielded dir {}: {e}", dir.display())))?;
    let unique = format!(
        "{}-{}.sqlite",
        hex::encode(&wallet.id()[..6]),
        next_db_seq(),
    );
    let db_path = dir.join(unique);
    let store = FileBackedShieldedStore::open_path(&db_path, 100)
        .map_err(|e| FrameworkError::Wallet(format!("open shielded store: {e}")))?;
    let pw = wallet.platform_wallet();
    Ok(Arc::new(NetworkShieldedCoordinator::new(
        pw.sdk_arc(),
        pw.sdk().network,
        db_path,
        store,
    )))
}

/// Monotonic per-process counter so each coordinator gets a distinct
/// SQLite file even when two binds in one test share a wallet id prefix.
fn next_db_seq() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

/// In-memory store for SH-005's witness-availability split. The
/// coordinator only accepts a FileBacked store, so the in-memory arm
/// drives the `operations::*` free functions directly with this store.
/// Its `witness()` is a hard `Err` (Found-027), which is exactly what
/// SH-005 pins.
pub fn in_memory_store() -> Arc<tokio::sync::RwLock<InMemoryShieldedStore>> {
    Arc::new(tokio::sync::RwLock::new(InMemoryShieldedStore::default()))
}

/// Poll `shielded_balances` after a forced sync until `account`'s
/// balance reaches `expected`, or `timeout` elapses.
///
/// Drives a `coordinator.try_sync(true)` each poll (the caught-up cooldown
/// is bypassed by `force=true`), mirroring the
/// [`super::tokens::wait_for_token_balance`] event-driven +
/// chain-confirmed shape. Returns the observed balance on success.
///
/// Errors: [`FrameworkError::Cleanup`] on timeout, carrying account,
/// expected and the last recoverable sync/read error for triage. Those
/// errors are retried until the deadline; tree inconsistency still panics.
pub async fn wait_for_shielded_balance(
    wallet: &TestWallet,
    handle: &ShieldedHandle,
    account: u32,
    expected: u64,
    timeout: Duration,
) -> FrameworkResult<u64> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let polled = match handle.try_sync().await {
            Ok(()) => handle.balances(wallet).await,
            Err(error) => Err(error),
        };
        let last_error = match polled {
            Ok(balances) => {
                let current = balances.get(&account).copied().unwrap_or(0);
                if current >= expected {
                    return Ok(current);
                }
                tracing::debug!(
                    target: "platform_wallet::e2e::shielded",
                    account,
                    current,
                    expected,
                    "shielded balance below target"
                );
                None
            }
            Err(error) => {
                tracing::debug!(
                    target: "platform_wallet::e2e::shielded",
                    account,
                    %error,
                    "shielded sync/balance read failed; retrying"
                );
                Some(error)
            }
        };

        if std::time::Instant::now() >= deadline {
            return Err(FrameworkError::Cleanup(format!(
                "wait_for_shielded_balance timed out after {timeout:?} \
                 (account={account} expected={expected} last_error={last_error:?})"
            )));
        }
        tokio::time::sleep(super::wait::DEFAULT_POLL_INTERVAL).await;
    }
}

/// Poll `account`'s reservation-aware unspent notes after each forced sync
/// until `ready` returns `Some`, or `timeout` elapses.
///
/// For assertions that need a specific note set (both change notes scanned,
/// a spent original replaced by its change) rather than a balance floor that
/// a partially scanned set may already satisfy. Recoverable sync/read errors
/// are retried and reported on timeout; tree inconsistency still panics.
pub async fn wait_for_unspent_notes<T>(
    wallet: &TestWallet,
    handle: &ShieldedHandle,
    account: u32,
    timeout: Duration,
    mut ready: impl FnMut(&[platform_wallet::wallet::shielded::ShieldedNote]) -> Option<T>,
) -> FrameworkResult<T> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let polled = match handle.try_sync().await {
            Ok(()) => unspent_notes(wallet, handle, account).await,
            Err(error) => Err(error),
        };
        let last_error = match polled {
            Ok(notes) => {
                if let Some(value) = ready(&notes) {
                    return Ok(value);
                }
                None
            }
            Err(error) => {
                tracing::debug!(
                    target: "platform_wallet::e2e::shielded",
                    account,
                    %error,
                    "shielded sync/note read failed; retrying"
                );
                Some(error)
            }
        };

        if std::time::Instant::now() >= deadline {
            return Err(FrameworkError::Cleanup(format!(
                "wait_for_unspent_notes timed out after {timeout:?} \
                 (account={account} last_error={last_error:?})"
            )));
        }
        tokio::time::sleep(super::wait::DEFAULT_POLL_INTERVAL).await;
    }
}

/// Thin wrapper over `shielded_default_address` returning the raw 43
/// bytes (SH-003 transfer-recipient plumbing). Errors if `account`
/// isn't bound.
pub async fn shielded_default_address_43(
    wallet: &TestWallet,
    account: u32,
) -> FrameworkResult<[u8; 43]> {
    wallet
        .platform_wallet()
        .shielded_default_address(account)
        .await
        .ok_or_else(|| {
            FrameworkError::Wallet(format!("shielded account {account} has no default address"))
        })
}

/// Best-effort teardown sweep: unshield any residual shielded balance on
/// every bound account back to the bank's primary transparent platform
/// address, preventing a bank-fund leak across a long suite.
///
/// **MUST NOT fail teardown.** Every error is swallowed and logged at
/// `warn`. Commitment-tree inconsistency is the exception: it always
/// stops the run and retains the tree as evidence. Mirrors `cancel_pending` and the PA
/// identity-sweep floor (best-effort, below-floor balances left for the
/// next-run orphan sweep).
///
/// Finally unregisters the wallet from its coordinator so the shared
/// coordinator's registry stays bounded across the suite. This purges
/// only the case's per-subwallet state (notes, spent marks, watermarks);
/// the chain-wide commitment tree is left intact for the next case.
pub async fn teardown_sweep_shielded(
    wallet: &TestWallet,
    handle: &ShieldedHandle,
    bank_addr_bech32m: &str,
) {
    let prover = shielded_prover();
    for &account in &handle.accounts {
        // Re-scan so the residual is current before we attempt to drain.
        if let Err(error) = handle.try_sync().await {
            tracing::warn!(
                account,
                ?error,
                "teardown sweep: sync failed; skipping account"
            );
            continue;
        }
        let balance = match handle.balances(wallet).await {
            Ok(b) => b.get(&account).copied().unwrap_or(0),
            Err(err) => {
                tracing::warn!(
                    target: "platform_wallet::e2e::shielded",
                    account,
                    error = %err,
                    "teardown sweep: balance read failed; skipping account"
                );
                continue;
            }
        };
        if balance == 0 {
            continue;
        }
        // The unshield pays its fee from the pool, so the sweep is the
        // unspent total minus the consensus unshield fee for spending
        // every unspent note.
        let unspent: Vec<u64> = {
            let store = handle.coordinator.store().read().await;
            match store.get_unspent_notes(SubwalletId::new(wallet.id(), account)) {
                Ok(notes) => notes.iter().map(|n| n.value).collect(),
                Err(err) => {
                    tracing::warn!(
                        target: "platform_wallet::e2e::shielded",
                        account,
                        error = %err,
                        "teardown sweep: unspent-note read failed; skipping account"
                    );
                    continue;
                }
            }
        };
        let platform_version = wallet.platform_wallet().sdk().version();
        let sweep_amount = match unshield_sweep_amount(&unspent, platform_version) {
            Ok(Some(amount)) => amount,
            Ok(None) => {
                tracing::info!(
                    target: "platform_wallet::e2e::shielded",
                    account,
                    balance,
                    "teardown sweep: residual does not cover the unshield fee; left in pool"
                );
                continue;
            }
            Err(err) => {
                tracing::warn!(
                    target: "platform_wallet::e2e::shielded",
                    account,
                    error = %err,
                    "teardown sweep: unshield fee computation failed; skipping account"
                );
                continue;
            }
        };
        match wallet
            .platform_wallet()
            .shielded_unshield_to(
                &handle.coordinator,
                &wallet.seed_bytes(),
                account,
                bank_addr_bech32m,
                sweep_amount,
                prover,
            )
            .await
        {
            Ok(()) => tracing::info!(
                target: "platform_wallet::e2e::shielded",
                account,
                sweep_amount,
                "teardown sweep: unshielded residual to bank"
            ),
            Err(err) => tracing::warn!(
                target: "platform_wallet::e2e::shielded",
                account,
                sweep_amount,
                error = %err,
                "teardown sweep: unshield failed (best-effort, swallowed)"
            ),
        }
    }

    // Bound the shared coordinator's registry: drop this case's
    // registration and per-subwallet store state. The chain-wide tree
    // (the speedup's carried-forward cache) is left intact.
    handle.coordinator.unregister_wallet(wallet.id()).await;
}

/// Orchard's minimum action count for an Unshield bundle (one spend plus
/// the change output pad to two actions), as the wallet's own unshield
/// reservation uses.
const UNSHIELD_MIN_ACTIONS: usize = 2;

/// Credits an Unshield can move out of a pool holding `unspent` note
/// values when it spends all of them: the total minus the consensus
/// unshield fee for that many actions. `None` when the fee eats it all.
fn unshield_sweep_amount(
    unspent: &[u64],
    platform_version: &dpp::version::PlatformVersion,
) -> Result<Option<u64>, dpp::ProtocolError> {
    let total: u64 = unspent.iter().sum();
    let fee = dpp::shielded::compute_shielded_unshield_fee(
        unspent.len().max(UNSHIELD_MIN_ACTIONS),
        platform_version,
    )?;
    Ok(total.checked_sub(fee).filter(|amount| *amount > 0))
}

// ---------------------------------------------------------------------------
// Adversarial injection hooks (SH-020..SH-035)
//
// These reach Drive with transitions the guarded `PlatformWallet::shielded_*`
// methods would never assemble: built with the harness's spend assembly over
// the DPP builders, then byte-tampered and broadcast directly. All live broadcasts are gated
// behind `adversarial_enabled()`.
// ---------------------------------------------------------------------------

/// A `SerializedBundle` field selector for [`mutate_serialized_bundle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundleField {
    /// Halo-2 proof bytes (SH-025).
    Proof,
    /// 64-byte binding signature (SH-034).
    BindingSignature,
    /// 32-byte Sinsemilla anchor (SH-026).
    Anchor,
    /// Net value balance (SH-022 / SH-024).
    ValueBalance,
}

/// How to mutate the selected byte field.
#[derive(Debug, Clone)]
pub enum BundleMutation {
    /// Overwrite the whole field with these bytes (length-flexible —
    /// truncation / overrun is itself part of the abuse surface).
    Overwrite(Vec<u8>),
    /// Zero every byte of the field.
    Zero,
    /// XOR-flip the byte at this index.
    FlipByte(usize),
}

/// Fails deterministically if an operation that must reject before proving requests a key.
pub struct NoProofProver;

impl OrchardProver for &NoProofProver {
    fn proving_key(&self) -> &ProvingKey {
        panic!("operation reached Orchard proving despite an invalid request")
    }
}

/// Broadcast a built [`StateTransition`] directly, returning the typed
/// backend error so an abuse case can assert the exact rejection variant.
/// Bypasses the guarded `shielded_*` methods.
///
/// **`Ok(())` means `check_tx` admitted the transition to the mempool —
/// NOT that it committed at consensus.** A transition can pass `check_tx`
/// and still be rejected when the block is processed. To learn the
/// consensus verdict, follow with [`wait_commit_raw`] (SD-002).
///
/// Gated: refuses unless [`adversarial_enabled`], so a stray malformed
/// broadcast can't pollute a normal functional run. Same broadcast path
/// PA-006 replays through.
pub async fn broadcast_raw(
    sdk: &Arc<dash_sdk::Sdk>,
    state_transition: &dpp::state_transition::StateTransition,
) -> Result<(), dash_sdk::Error> {
    use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;

    if !adversarial_enabled() {
        return Err(dash_sdk::Error::Config(format!(
            "broadcast_raw refused: set {ADVERSARIAL_GATE_ENV} to run the abuse pass"
        )));
    }
    state_transition.broadcast(sdk.as_ref(), None).await
}

/// Wait for an already-broadcast [`StateTransition`]'s **consensus**
/// outcome (commit), the verdict [`broadcast_raw`] cannot observe.
///
/// `Ok(_)` means the transition COMMITTED — Drive processed the block,
/// applied the state change, and returned a verifiable proof. `Err(_)`
/// carries the consensus rejection reason (e.g. nullifier-already-spent),
/// the evidence an adversarial probe must surface rather than swallow.
///
/// Polls `wait_for_state_transition_result` via the SDK's
/// `wait_for_response` (proof-verified), capped at `timeout`. Use after
/// [`broadcast_raw`] to turn a mempool-admission probe into a
/// consensus-commit probe (SD-002).
///
/// Gated like [`broadcast_raw`].
pub async fn wait_commit_raw(
    sdk: &Arc<dash_sdk::Sdk>,
    state_transition: &dpp::state_transition::StateTransition,
    timeout: Duration,
) -> Result<dpp::state_transition::proof_result::StateTransitionProofResult, dash_sdk::Error> {
    use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
    use dash_sdk::platform::transition::put_settings::PutSettings;
    use dpp::state_transition::proof_result::StateTransitionProofResult;

    if !adversarial_enabled() {
        return Err(dash_sdk::Error::Config(format!(
            "wait_commit_raw refused: set {ADVERSARIAL_GATE_ENV} to run the abuse pass"
        )));
    }
    let settings = PutSettings {
        wait_timeout: Some(timeout),
        ..Default::default()
    };
    state_transition
        .wait_for_response::<StateTransitionProofResult>(sdk.as_ref(), Some(settings))
        .await
}

/// Require a typed backend consensus rejection with an attack-specific code.
/// Transport failures, SDK proof errors and timeouts never establish rejection.
pub fn assert_consensus_rejection(error: &dash_sdk::Error, expected_codes: &[u32]) {
    let consensus = error.consensus_error().unwrap_or_else(|| {
        panic!("expected backend consensus rejection, observed unrelated failure: {error:?}")
    });
    assert!(
        expected_codes.contains(&consensus.code()),
        "expected consensus code in {expected_codes:?}, got {}: {consensus:?}",
        consensus.code(),
    );
}

/// Require rejection at CheckTx or consensus for the specified attack.
/// An admitted transition whose execution cannot be observed fails: this helper
/// has no independent chain-state evidence that could establish harmlessness.
pub async fn assert_adv_rejected(
    sdk: &Arc<dash_sdk::Sdk>,
    probe: &str,
    broadcast: &Result<(), dash_sdk::Error>,
    state_transition: &dpp::state_transition::StateTransition,
    timeout: Duration,
    expected_codes: &[u32],
) {
    let commit_error;
    let error = match broadcast {
        Err(error) => error,
        Ok(()) => {
            commit_error = wait_commit_raw(sdk, state_transition, timeout)
                .await
                .expect_err("malformed transition committed at consensus");
            &commit_error
        }
    };
    assert_consensus_rejection(error, expected_codes);
    let stage = if broadcast.is_err() {
        "check_tx"
    } else {
        "consensus"
    };
    tracing::info!(target: "platform_wallet::e2e::shielded",
        "ADV-VERDICT probe={probe} stage={stage} result=rejected detail=\"{error}\"");
}

/// Mutate one `SerializedBundle` field of a built shielded
/// [`StateTransition`] in place, before broadcast (SH-022/024/025/026/034).
///
/// The shielded transition V0 structs expose `actions` / `value_balance`
/// (or `unshielding_amount`) / `anchor` / `proof` / `binding_signature`
/// as public fields, so the tamper is a direct field write — no byte
/// offsets. The Orchard proof + binding signature are bound to these
/// public inputs, so any mutation yields a transition the BACKEND must
/// reject. Returns an error if `field` doesn't apply to the transition's
/// type (e.g. `ValueBalance` on an unshield, which carries
/// `unshielding_amount` instead — use [`BundleField::ValueBalance`] for
/// both; this maps it onto whichever field the variant has).
pub fn mutate_serialized_bundle(
    st: &mut dpp::state_transition::StateTransition,
    field: BundleField,
    mutation: &BundleMutation,
) -> FrameworkResult<()> {
    use dpp::state_transition::StateTransition;

    /// Apply `mutation` to a `Vec<u8>` field (proof).
    fn mutate_vec(buf: &mut Vec<u8>, m: &BundleMutation) {
        match m {
            BundleMutation::Overwrite(bytes) => *buf = bytes.clone(),
            BundleMutation::Zero => buf.iter_mut().for_each(|b| *b = 0),
            BundleMutation::FlipByte(i) => {
                if let Some(b) = buf.get_mut(*i) {
                    *b ^= 0xFF;
                }
            }
        }
    }
    /// Apply `mutation` to a fixed-size byte array field (anchor / sig).
    fn mutate_arr(buf: &mut [u8], m: &BundleMutation) {
        match m {
            BundleMutation::Overwrite(bytes) => {
                for (dst, src) in buf.iter_mut().zip(bytes.iter()) {
                    *dst = *src;
                }
            }
            BundleMutation::Zero => buf.iter_mut().for_each(|b| *b = 0),
            BundleMutation::FlipByte(i) => {
                if let Some(b) = buf.get_mut(*i) {
                    *b ^= 0xFF;
                }
            }
        }
    }

    macro_rules! tamper_v0 {
        ($v0:expr, $has_value_balance:tt) => {{
            match field {
                BundleField::Proof => mutate_vec(&mut $v0.proof, mutation),
                BundleField::BindingSignature => mutate_arr(&mut $v0.binding_signature, mutation),
                BundleField::Anchor => mutate_arr(&mut $v0.anchor, mutation),
                BundleField::ValueBalance => tamper_v0!(@value $v0, $has_value_balance),
            }
        }};
        (@value $v0:expr, value_balance) => {{
            // value_balance is u64; the overwrite's first 8 LE bytes set it.
            if let BundleMutation::Overwrite(bytes) = mutation {
                let mut le = [0u8; 8];
                for (d, s) in le.iter_mut().zip(bytes.iter()) {
                    *d = *s;
                }
                $v0.value_balance = u64::from_le_bytes(le);
            } else if matches!(mutation, BundleMutation::Zero) {
                $v0.value_balance = 0;
            } else {
                $v0.value_balance = $v0.value_balance.wrapping_add(1);
            }
        }};
        (@value $v0:expr, unshielding_amount) => {{
            if let BundleMutation::Overwrite(bytes) = mutation {
                let mut le = [0u8; 8];
                for (d, s) in le.iter_mut().zip(bytes.iter()) {
                    *d = *s;
                }
                $v0.unshielding_amount = u64::from_le_bytes(le);
            } else if matches!(mutation, BundleMutation::Zero) {
                $v0.unshielding_amount = 0;
            } else {
                $v0.unshielding_amount = $v0.unshielding_amount.wrapping_add(1);
            }
        }};
    }

    use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
    use dpp::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition;
    use dpp::state_transition::unshield_transition::UnshieldTransition;

    match st {
        StateTransition::Unshield(UnshieldTransition::V0(v0)) => {
            tamper_v0!(v0, unshielding_amount)
        }
        StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(v0)) => {
            tamper_v0!(v0, value_balance)
        }
        StateTransition::ShieldedWithdrawal(ShieldedWithdrawalTransition::V0(v0)) => {
            tamper_v0!(v0, unshielding_amount)
        }
        other => {
            return Err(FrameworkError::Wallet(format!(
                "mutate_serialized_bundle: unsupported transition variant for tampering: {:?}",
                std::mem::discriminant(other)
            )));
        }
    }
    Ok(())
}

/// Build a real, valid Type-17 unshield [`StateTransition`] for `account`
/// against the wallet's synced notes WITHOUT broadcasting it — the shared
/// capture seam for the byte-tamper abuse cases (SH-022/024/025/026/034).
///
/// Spends every unspent note of the account; the builder returns the
/// surplus as shielded change. No note is reserved: the abuse case
/// discards the transition after tampering.
pub async fn capture_unshield_st(
    wallet: &TestWallet,
    handle: &ShieldedHandle,
    account: u32,
    to_platform_addr: &dpp::address_funds::PlatformAddress,
    amount: u64,
) -> FrameworkResult<dpp::state_transition::StateTransition> {
    let notes = unspent_notes(wallet, handle, account).await?;
    build_unshield_st_against_notes(wallet, handle, account, to_platform_addr, amount, 0, &notes)
        .await
}

/// All unspent notes for `account`, so an abuse case can capture a note
/// to build a second (double-spend / replay) or duplicated (intra-bundle)
/// transition against.
pub async fn unspent_notes(
    wallet: &TestWallet,
    handle: &ShieldedHandle,
    account: u32,
) -> FrameworkResult<Vec<ShieldedNote>> {
    let id = SubwalletId::new(wallet.platform_wallet().wallet_id(), account);
    handle
        .coordinator
        .store()
        .read()
        .await
        .get_unspent_notes(id)
        .map_err(|e| FrameworkError::Wallet(format!("unspent_notes: {e}")))
}

/// Build a Type-17 unshield [`StateTransition`] against a CHOSEN note set,
/// SKIPPING the wallet's reservation guard — the build-against-note seam
/// for the double-spend (SH-020), replay (SH-021), and intra-bundle-duplicate
/// (SH-033) abuse cases. `_exact_fee` is kept for call-site symmetry; the
/// DPP builder derives the on-wire fee itself, so it cannot inject
/// underpayment.
///
/// The wallet exposes no build-without-broadcast spend path, so this
/// assembles the spend from public pieces: the notes' witnesses at the
/// shallowest checkpoint whose root Platform recorded (as the wallet's
/// spend path selects its anchor), then the DPP unshield builder.
pub async fn build_unshield_st_against_notes(
    wallet: &TestWallet,
    handle: &ShieldedHandle,
    account: u32,
    to_platform_addr: &dpp::address_funds::PlatformAddress,
    amount: u64,
    _exact_fee: u64,
    notes: &[ShieldedNote],
) -> FrameworkResult<dpp::state_transition::StateTransition> {
    let pw = wallet.platform_wallet();
    let sdk = pw.sdk();
    let network = sdk.network;
    let keyset = OrchardKeySet::from_seed(&wallet.seed_bytes(), network, account)
        .map_err(|e| FrameworkError::Wallet(format!("build_unshield_st: keyset: {e}")))?;
    let spend_auth_key = spend_authorizing_key(&wallet.seed_bytes(), network, account)?;
    let change_addr = orchard_address(&keyset.default_address)?;

    let (ShieldedAnchors(recorded), _) = ShieldedAnchors::fetch_current_with_metadata(sdk)
        .await
        .map_err(|e| FrameworkError::Wallet(format!("build_unshield_st: anchors: {e}")))?;
    let recorded: std::collections::HashSet<[u8; 32]> = recorded.into_iter().collect();
    let (spends, anchor) = {
        let store = handle.coordinator.store().read().await;
        select_recorded_spends(&*store, notes, &recorded)?
    };

    let (st, _fee) = build_unshield_transition(
        spends,
        *to_platform_addr,
        amount,
        &change_addr,
        &keyset.full_viewing_key,
        &spend_auth_key,
        anchor,
        &shielded_prover(),
        [0u8; 36],
        sdk.version(),
    )
    .map_err(|e| FrameworkError::Wallet(format!("build_unshield_st: build: {e}")))?;
    Ok(st)
}

/// Checkpoint depths probed for a recorded anchor; matches the commitment
/// tree's checkpoint retention.
const MAX_ANCHOR_PROBE_DEPTH: usize = 100;

/// Witness every note at the shallowest checkpoint depth whose root is in
/// `recorded`, returning the spends and that shared anchor.
fn select_recorded_spends<S: ShieldedStore>(
    store: &S,
    notes: &[ShieldedNote],
    recorded: &std::collections::HashSet<[u8; 32]>,
) -> FrameworkResult<(Vec<SpendableNote>, Anchor)> {
    if notes.is_empty() {
        return Err(FrameworkError::Wallet("no notes to spend".into()));
    }
    let prepared = notes
        .iter()
        .map(|note| {
            let orchard_note = deserialize_note(&note.note_data).ok_or_else(|| {
                FrameworkError::Wallet(format!(
                    "Failed to deserialize note at position {}",
                    note.position
                ))
            })?;
            let cmx = ExtractedNoteCommitment::from_bytes(&note.cmx)
                .into_option()
                .ok_or_else(|| {
                    FrameworkError::Wallet(format!(
                        "invalid stored cmx for note at position {}",
                        note.position
                    ))
                })?;
            Ok((note.position, orchard_note, cmx))
        })
        .collect::<FrameworkResult<Vec<_>>>()?;

    for depth in 0..MAX_ANCHOR_PROBE_DEPTH {
        let mut spends = Vec::with_capacity(prepared.len());
        let mut anchor: Option<Anchor> = None;
        for (position, note, cmx) in &prepared {
            let Some(merkle_path) = store.witness_at_depth(*position, depth).map_err(|e| {
                FrameworkError::Wallet(format!("witness for the note at position {position}: {e}"))
            })?
            else {
                // Not witnessable this deep; no older checkpoint covers it.
                return Err(FrameworkError::Wallet(format!(
                    "no recorded anchor covers the note at position {position}"
                )));
            };
            let witness_anchor = merkle_path.root(*cmx);
            if anchor.is_some_and(|prev| prev.to_bytes() != witness_anchor.to_bytes()) {
                return Err(FrameworkError::Wallet(format!(
                    "witness anchor mismatch across selected notes (position {position})"
                )));
            }
            anchor = Some(witness_anchor);
            spends.push(SpendableNote {
                note: *note,
                merkle_path,
            });
        }
        if let Some(anchor) = anchor.filter(|anchor| recorded.contains(&anchor.to_bytes())) {
            return Ok((spends, anchor));
        }
    }
    Err(FrameworkError::Wallet(
        "no recorded anchor covers the selected notes".into(),
    ))
}

/// Decode a stored note: `recipient(43) || value(8 LE) || rho(32) || rseed(32)`.
fn deserialize_note(data: &[u8]) -> Option<Note> {
    let data: &[u8; 115] = data.try_into().ok()?;
    let recipient_bytes: [u8; 43] = data[0..43].try_into().ok()?;
    let recipient = PaymentAddress::from_raw_address_bytes(&recipient_bytes).into_option()?;
    let value = NoteValue::from_raw(u64::from_le_bytes(data[43..51].try_into().ok()?));
    let rho = Rho::from_bytes(&data[51..83].try_into().ok()?).into_option()?;
    let rseed = RandomSeed::from_bytes(data[83..115].try_into().ok()?, &rho).into_option()?;
    Note::from_parts(recipient, value, rho, rseed).into_option()
}

/// The account's ZIP-32 spend authorizing key. `OrchardKeySet` keeps its
/// own crate-private, so the harness derives it from the seed the same way.
fn spend_authorizing_key(
    seed: &[u8],
    network: dashcore::Network,
    account: u32,
) -> FrameworkResult<SpendAuthorizingKey> {
    let coin_type = match network {
        dashcore::Network::Mainnet => 5,
        _ => 1,
    };
    let account_id = zip32::AccountId::try_from(account)
        .map_err(|_| FrameworkError::Wallet(format!("invalid shielded account {account}")))?;
    let sk = SpendingKey::from_zip32_seed(seed, coin_type, account_id)
        .map_err(|e| FrameworkError::Wallet(format!("ZIP-32 derivation: {e}")))?;
    Ok(SpendAuthorizingKey::from(&sk))
}

fn orchard_address(address: &PaymentAddress) -> FrameworkResult<OrchardAddress> {
    OrchardAddress::from_raw_bytes(&address.to_raw_address_bytes())
        .map_err(|_| FrameworkError::Wallet("PaymentAddress to OrchardAddress".into()))
}

/// Build a Type-18 shield-from-asset-lock [`StateTransition`] paying the
/// account's default Orchard address, WITHOUT broadcasting it — the capture
/// seam for SH-035's replay. `private_key` is the asset lock's one-time key
/// (see [`derive_asset_lock_private_key`]).
pub fn build_shield_from_asset_lock_st<P: OrchardProver>(
    sdk: &dash_sdk::Sdk,
    keys: &AccountViewingKeys,
    asset_lock_proof: dpp::prelude::AssetLockProof,
    private_key: &[u8],
    amount: u64,
    prover: &P,
) -> Result<dpp::state_transition::StateTransition, PlatformWalletError> {
    let recipient = OrchardAddress::from_raw_bytes(&keys.default_address.to_raw_address_bytes())
        .map_err(|_| {
            PlatformWalletError::ShieldedBuildError("PaymentAddress to OrchardAddress".into())
        })?;
    build_shield_from_asset_lock_transition(
        &recipient,
        amount,
        asset_lock_proof,
        private_key,
        prover,
        [0u8; 36],
        Some(keys.outgoing_viewing_key.clone()),
        None,
        0,
        sdk.version(),
    )
    .map_err(|e| PlatformWalletError::ShieldedBuildError(e.to_string()))
}

/// The one-time asset-lock private key at `path`, derived from `seed`
/// (seed → master xpriv → `derive_priv`). The asset-lock builder returns
/// only the proof and the path.
pub fn derive_asset_lock_private_key(
    seed: &[u8],
    network: dashcore::Network,
    path: &key_wallet::bip32::DerivationPath,
) -> FrameworkResult<[u8; 32]> {
    let root = key_wallet::wallet::root_extended_keys::RootExtendedPrivKey::new_master(seed)
        .map_err(|e| FrameworkError::Wallet(format!("asset-lock key: invalid seed: {e}")))?;
    let derived = root
        .to_extended_priv_key(network)
        .derive_priv(path)
        .map_err(|e| FrameworkError::Wallet(format!("asset-lock key: derive_priv: {e}")))?;
    Ok(*derived.private_key.to_bytes())
}

/// Inject a `ShieldedNote` with caller-controlled `note_data` / `cmx` /
/// `nullifier` into a store, for the serde-abuse SH-027. A malformed
/// `note_data` (≠115 bytes) must surface a typed error — never a panic —
/// when the spend path's `deserialize_note` reads it.
///
/// This seam IS achievable through the public `ShieldedStore` trait
/// (`save_note` + `append_commitment`), so it is wired live. Builds a
/// note that note-selection will pick (`value > 0`, unspent) but whose
/// `note_data` the caller controls.
pub async fn seed_malformed_note<S>(
    store: &Arc<tokio::sync::RwLock<S>>,
    id: platform_wallet::wallet::shielded::SubwalletId,
    value: u64,
    note_data: Vec<u8>,
    cmx: [u8; 32],
    nullifier: [u8; 32],
) -> FrameworkResult<()>
where
    S: platform_wallet::wallet::shielded::ShieldedStore,
{
    use platform_wallet::wallet::shielded::{ShieldedNote, ShieldedStore};
    let note = ShieldedNote {
        position: 0,
        cmx,
        nullifier,
        block_height: 0,
        is_spent: false,
        value,
        note_data,
    };
    let mut guard = store.write().await;
    guard
        .save_note(id, &note)
        .map_err(|e| FrameworkError::Wallet(format!("seed_malformed_note: save_note: {e}")))?;
    guard
        .append_commitment(&cmx, true)
        .map_err(|e| FrameworkError::Wallet(format!("seed_malformed_note: append: {e}")))?;
    Ok(())
}

/// Offset of `rho`'s last byte in the 115-byte stored note encoding.
pub const NOTE_RHO_LAST_BYTE: usize = 82;

/// A well-formed stored note for `recipient` worth `value`, encoded as the
/// wallet stores it (`recipient(43) || value(8 LE) || rho(32) || rseed(32)`),
/// plus its commitment. Lets a probe corrupt exactly one field.
pub fn valid_stored_note(recipient: PaymentAddress, value: u64) -> (Vec<u8>, [u8; 32]) {
    let rho = Rho::from_bytes(&[0; 32]).expect("zero is a canonical rho");
    let rseed = RandomSeed::from_bytes([7; 32], &rho).expect("fixed rseed is valid for rho");
    let note = Note::from_parts(recipient, NoteValue::from_raw(value), rho, rseed)
        .expect("note has a commitment");
    let mut data = Vec::with_capacity(115);
    data.extend_from_slice(&note.recipient().to_raw_address_bytes());
    data.extend_from_slice(&value.to_le_bytes());
    data.extend_from_slice(&note.rho().to_bytes());
    data.extend_from_slice(note.rseed().as_bytes());
    let cmx = ExtractedNoteCommitment::from(note.commitment()).to_bytes();
    (data, cmx)
}

#[cfg(test)]
mod tests {
    use dpp::shielded::compute_shielded_unshield_fee;
    use dpp::version::PlatformVersion;

    use super::{
        deserialize_note, unshield_sweep_amount, valid_stored_note, NOTE_RHO_LAST_BYTE,
        UNSHIELD_MIN_ACTIONS,
    };
    use grovedb_commitment_tree::ExtractedNoteCommitment;
    use platform_wallet::wallet::shielded::OrchardKeySet;

    #[test]
    fn should_build_a_stored_note_each_corruption_breaks_in_isolation() {
        let keyset =
            OrchardKeySet::from_seed(&[1; 64], dashcore::Network::Testnet, 0).expect("keyset");
        let (data, cmx) = valid_stored_note(keyset.address_at(0), 1_120_000_000);
        assert_eq!(data.len(), 115);
        let note = deserialize_note(&data).expect("well-formed note decodes");
        assert_eq!(note.value().inner(), 1_120_000_000);
        assert!(bool::from(
            ExtractedNoteCommitment::from_bytes(&cmx).is_some()
        ));

        let mut bad_rho = data.clone();
        bad_rho[NOTE_RHO_LAST_BYTE] ^= 0x80;
        assert!(
            deserialize_note(&bad_rho).is_none(),
            "non-canonical rho must not decode"
        );
        assert!(bool::from(
            ExtractedNoteCommitment::from_bytes(&[0xFF; 32]).is_none()
        ));
    }

    #[test]
    fn should_accept_only_the_expected_typed_consensus_rejection() {
        use dpp::consensus::ConsensusError;
        let error = dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
            ConsensusError::DefaultError,
        )));
        super::assert_consensus_rejection(&error, &[1]);
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            super::assert_consensus_rejection(&error, &[40902])
        }))
        .is_err());
    }

    #[test]
    fn should_fail_on_timeout_and_client_errors_even_with_attack_words() {
        let errors = [
            dash_sdk::Error::TimeoutReached(std::time::Duration::from_secs(1), "elapsed".into()),
            dash_sdk::Error::InvalidProvedResponse("invalid proof verification nullifier".into()),
            dash_sdk::Error::Generic("invalid anchor 40900".into()),
        ];
        for error in errors {
            assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                super::assert_consensus_rejection(&error, &[40900, 40901, 40902])
            }))
            .is_err());
        }
    }

    #[test]
    fn unshield_sweep_leaves_exactly_the_unshield_fee() {
        let pv = PlatformVersion::latest();
        // SH-018's residual: one note the old fixed 5M headroom could not sweep.
        let notes = [1_287_148_800];
        let fee = compute_shielded_unshield_fee(UNSHIELD_MIN_ACTIONS, pv).expect("fee");
        assert_eq!(
            unshield_sweep_amount(&notes, pv).expect("fee"),
            Some(notes[0] - fee)
        );
    }

    #[test]
    fn unshield_sweep_prices_every_spent_note() {
        let pv = PlatformVersion::latest();
        let notes = [400_000_000; 3];
        let fee = compute_shielded_unshield_fee(3, pv).expect("fee");
        assert!(fee > compute_shielded_unshield_fee(UNSHIELD_MIN_ACTIONS, pv).expect("fee"));
        assert_eq!(
            unshield_sweep_amount(&notes, pv).expect("fee"),
            Some(1_200_000_000 - fee)
        );
    }

    #[test]
    fn unshield_sweep_skips_a_residual_the_fee_consumes() {
        let pv = PlatformVersion::latest();
        let fee = compute_shielded_unshield_fee(UNSHIELD_MIN_ACTIONS, pv).expect("fee");
        assert_eq!(unshield_sweep_amount(&[fee], pv).expect("fee"), None);
        assert_eq!(unshield_sweep_amount(&[], pv).expect("fee"), None);
    }
}
