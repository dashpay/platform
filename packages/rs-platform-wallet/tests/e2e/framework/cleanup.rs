//! Cleanup paths: startup [`sweep_orphans`] and per-test
//! [`teardown_one`]. Both reconstruct the wallet from the registry
//! seed, sync, and drain every fund source back to the bank by
//! walking the per-source-type sweep helpers. Best-effort: errors
//! are logged and the registry retains the entry for the next run.
//!
//! Sink architecture: Platform-side sweeps (addresses AND identities)
//! land on the bank's Platform address —
//! [`super::bank::BankWallet::primary_receive_address`] — the single
//! Platform-side funding pool. See [`super::bank_rebalance`] for the
//! design contract.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use super::harness_persister::HarnessPersister;
use super::platform_pool;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::IdentityBalance;
use dashcore::{Address, OutPoint, Transaction};
use dpp::address_funds::{AddressFundsFeeStrategyStep, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::prelude::Identifier;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::version::PlatformVersion;
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::managed_account::address_pool::DIP17_GAP_LIMIT;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::{ChildIndex, Network};
use platform_wallet::wallet::platform_addresses::InputSelection;
use platform_wallet::{PlatformWallet, PlatformWalletError, PlatformWalletManager};
use simple_signer::signer::SimpleSigner;

use super::signer_derivation::from_seed_for_platform_addresses;

use super::signer::SeedBackedIdentitySigner;

use super::bank::{core_send, BankWallet};
use super::bank_identity::BankIdentity;
use super::registry::{EntryStatus, PersistentTestWalletRegistry, RegistryEntry, WalletSeedHash};
use super::wallet_factory::{TestWallet, DEFAULT_ACCOUNT_INDEX_PUB, DEFAULT_KEY_CLASS_PUB};
use super::{make_platform_signer, FrameworkError, FrameworkResult};

/// Sweep gate: a wallet's `P2pkh` addresses are only swept if their
/// balance can plausibly satisfy the protocol's `min_input_amount`. Below that, no input can
/// pass `address_funds` validation and the broadcast would fail anyway.
/// Pulled from `PlatformVersion` rather than a hardcoded constant so we
/// stay in lock-step with whatever the active version dictates.
fn min_input_amount(version: &PlatformVersion) -> Credits {
    version.dpp.state_transitions.address_funds.min_input_amount
}

/// Public mirror of [`min_input_amount`] for tests that want to pin
/// the cleanup gate against the active platform version (PA-004b /
/// PA-009 boundary cases). Reads the same field, so a protocol bump
/// shifts both the harness gate and the test's expected value in
/// lockstep.
pub fn cleanup_dust_gate(version: &PlatformVersion) -> Credits {
    min_input_amount(version)
}

/// Default per-step timeout for cleanup polls.
pub const CLEANUP_STEP_TIMEOUT: Duration = Duration::from_secs(60);

/// Best-effort sweep of a wallet's residual platform credits back to
/// the bank.
///
/// Used by [`sweep_orphans`] / [`teardown_one`] to decide whether to
/// drop the registry entry or retain it as `Failed` for next-run
/// retry. The contract is:
///
/// - If the `P2pkh` residual is below the protocol's `min_input_amount`
///   (the sweep-fee minimum), the dust is abandoned — no recovery is
///   possible without a bank top-up. The abandoned credit total is
///   tracked in [`Self::dust_abandoned`], surfaced in the post-sweep
///   summary log, and counted in the funding ledger once, by the sweep
///   that removes the entry. (V27-004 — accept-dust policy.)
/// - The registry entry is removed only when the report is clean
///   ([`Self::has_failures`]): no broadcast failed, and no funds are
///   left the sweep could not recover yet — proven `P2pqkh` credits the
///   harness does not spend, or Core coins not final, locked, not in
///   the wallet's Core view, left by a send that spent other coins than
///   planned, or arrived during the sweep ([`Self::core_outstanding`]).
///   Successful
///   broadcasts alone do not remove it.
/// - Otherwise the registry entry is retained and marked
///   [`EntryStatus::Failed`] with its outstanding Core coins, so
///   [`sweep_orphans`] retries it on a later pass.
///
/// QA-V26-006 — prior to this struct every helper returned `Ok(())`
/// after logging a warn, so a broadcast failure looked identical to
/// "nothing to sweep" and the registry was purged unconditionally on
/// the happy-path branch — silently leaking the funds.
#[derive(Debug, Default)]
pub struct SweepReport {
    /// Sub-sweeps that attempted a broadcast and succeeded
    /// (transition built, signed, broadcast Ok'd by the SDK).
    pub broadcasts_succeeded: u32,
    /// Sub-sweeps that attempted a broadcast and the SDK / chain
    /// rejected it. Each entry is a one-line description with the
    /// seed-hash + step name embedded for grep-ability.
    pub broadcast_failures: Vec<String>,
    /// `true` once a sub-sweep found funds and attempted a broadcast,
    /// whether or not it succeeded; [`Self::broadcasts_succeeded`]
    /// counts the ones that did.
    pub had_funds_to_recover: bool,
    /// Total credits left behind on platform addresses whose balance
    /// fell below `min_input_amount` (the protocol-level sweep-fee
    /// minimum). The accept-dust policy (V27-004) does not retain the
    /// registry entry for it — bootstrap retry can't recover dust
    /// without a bank top-up — so this counter, added to the funding
    /// ledger when the entry is removed, is the only surface for
    /// tracking how much was abandoned.
    pub dust_abandoned: Credits,
    /// Σ of `amount` across every successful
    /// `transfer_credits_to_addresses` broadcast in
    /// [`sweep_identities_with_seed`]. Direct evidence that this
    /// sweep moved identity credits to the bank's Platform address —
    /// preferred over post-hoc bank-address balance deltas, which
    /// are contaminated by sibling tests' funding spends on the
    /// process-shared bank wallet under parallel execution.
    /// (QA-V39-001.)
    pub swept_identity_credits: Credits,
    /// Funds the sweep found but could not recover yet: Core coins
    /// that are not final, or Platform credits on post-quantum
    /// addresses the harness does not spend. Each keeps the registry
    /// entry, like a broadcast failure.
    pub unrecovered: Vec<String>,
    /// Core coins still outstanding after the sweep: pending, unseen, or
    /// left by a failed send ([`CoreSweepPlan::outstanding`]). A kept
    /// registry entry records them, so a retry without them in its Core
    /// view keeps the entry too.
    pub core_outstanding: Vec<OutPoint>,
}

impl SweepReport {
    /// Did any sub-sweep attempt a broadcast that the SDK / chain
    /// rejected, or leave funds it could not recover yet? Used to
    /// decide whether the registry entry should be removed (clean) or
    /// transitioned to `Failed` (retry next run).
    pub fn has_failures(&self) -> bool {
        !self.broadcast_failures.is_empty()
            || !self.unrecovered.is_empty()
            || !self.core_outstanding.is_empty()
    }
}

/// Outcome buckets for the post-sweep summary log on
/// [`sweep_orphans`]. Distinguishes "successfully drained" from
/// "skipped, nothing to do" from "tried and failed" — operators
/// reading the log no longer have to assume `count = N` means N
/// wallets actually landed funds back at the bank.
#[derive(Debug, Default)]
struct OrphanSweepSummary {
    swept_with_broadcast: u32,
    skipped_no_funds: u32,
    failed_retained: u32,
    /// Σ of [`SweepReport::dust_abandoned`] across all swept entries.
    /// Reported in the summary so operators see how much was left as
    /// sub-fee residual — the only path through which credits are
    /// silently dropped from the registry under the accept-dust
    /// policy. (V27-004)
    dust_abandoned_total: Credits,
}

impl OrphanSweepSummary {
    /// Count an entry swept without failures: as swept only when a broadcast succeeded.
    fn record_clean(&mut self, report: &SweepReport) {
        if report.broadcasts_succeeded > 0 {
            self.swept_with_broadcast += 1;
        } else {
            self.skipped_no_funds += 1;
        }
        self.dust_abandoned_total = self
            .dust_abandoned_total
            .saturating_add(report.dust_abandoned);
    }
}

/// Sweep wallets left over from prior (likely panicked) runs.
/// For each registry entry: reconstruct the wallet, sync, drain to
/// the bank if above [`min_input_amount`], then drop the entry IFF
/// the sweep's report is clean ([`SweepReport::has_failures`]). A
/// failed broadcast, or funds left unrecovered (proven `P2pqkh`
/// credits, Core coins pending, locked or not in the wallet's Core
/// view, including those the entry recorded), keeps the entry as
/// [`EntryStatus::Failed`] for a later retry — the loop never aborts.
/// (QA-V26-006)
pub async fn sweep_orphans(
    manager: &Arc<PlatformWalletManager<HarnessPersister>>,
    bank: &BankWallet,
    bank_identity: &BankIdentity,
    registry: &PersistentTestWalletRegistry,
    network: Network,
) -> FrameworkResult<usize> {
    let orphans = registry.list_orphans();
    if orphans.is_empty() {
        return Ok(0);
    }
    tracing::info!(
        count = orphans.len(),
        "sweeping orphan test wallets from prior runs"
    );

    let mut summary = OrphanSweepSummary::default();
    for (hash, entry) in orphans {
        match sweep_one(manager, bank, bank_identity, &hash, &entry, network).await {
            Ok(report) if !report.has_failures() => {
                summary.record_clean(&report);
                if let Err(err) = settle_entry(
                    registry,
                    &hash,
                    &report,
                    super::funding_ledger::record_dust_abandoned,
                ) {
                    tracing::warn!(
                        wallet_id = %hex::encode(hash),
                        error = %err,
                        "swept funds but failed to drop registry entry"
                    );
                }
            }
            Ok(report) => {
                tracing::error!(
                    wallet_id = %hex::encode(hash),
                    failure_count = report.broadcast_failures.len(),
                    failures = ?report.broadcast_failures,
                    unrecovered = ?report.unrecovered,
                    "orphan sweep had broadcast failures or unrecovered funds; flipping registry entry to \
                     Failed for next-run retry — funds remain stranded on this seed"
                );
                if let Err(err) = settle_entry(
                    registry,
                    &hash,
                    &report,
                    super::funding_ledger::record_dust_abandoned,
                ) {
                    tracing::warn!(
                        wallet_id = %hex::encode(hash),
                        error = %err,
                        "failed to keep the registry entry as Failed with its outstanding coins"
                    );
                }
                summary.failed_retained += 1;
            }
            Err(err) => {
                tracing::error!(
                    wallet_id = %hex::encode(hash),
                    error = %err,
                    "orphan sweep aborted with hard error; entry retained as Failed \
                     for next-run retry"
                );
                let _ = registry.set_status(&hash, EntryStatus::Failed);
                summary.failed_retained += 1;
            }
        }
    }
    tracing::info!(
        target: "platform_wallet::e2e::cleanup",
        swept_with_broadcast = summary.swept_with_broadcast,
        skipped_no_funds = summary.skipped_no_funds,
        failed_retained = summary.failed_retained,
        dust_abandoned_total = summary.dust_abandoned_total,
        "orphan sweep summary"
    );
    Ok(summary.swept_with_broadcast as usize)
}

/// Build a Platform-payment [`SimpleSigner`] keyed for every
/// synced/generated address index in account `DEFAULT_ACCOUNT_INDEX_PUB`
/// plus one `DIP17_GAP_LIMIT` forward window — the sweep-path mirror of
/// `BankWallet::derive_pool_signer` (#557).
///
/// `wallet` must have completed `sync_balances()` so the managed
/// account's `addresses` map reflects the on-chain funded pool. The
/// sweep transfer uses `InputSelection::Explicit` + `ReduceOutput(0)`
/// (no `auto_select_inputs`, no change branch), so the signing key set
/// is exactly the synced funded inputs; the margin covers pool
/// addresses generated but not yet balance-synced. Bounded — no
/// run-time index advancement. Replaces the static `0..DIP17_GAP_LIMIT`
/// `make_platform_signer` window that left drifted-index sweep inputs
/// unsignable (#556/#559). No funded pool → plain gap-window fallback.
async fn derive_sweep_pool_signer(
    wallet: &Arc<PlatformWallet>,
    seed_bytes: &[u8; 64],
    network: Network,
) -> FrameworkResult<SimpleSigner> {
    let highest_index = platform_pool::max_derived_index(wallet, DEFAULT_ACCOUNT_INDEX_PUB)
        .await
        .map_err(|err| {
            FrameworkError::Cleanup(format!("sweep pool signer: max derived index: {err}"))
        })?;

    let ceiling = match highest_index {
        Some(hi) => hi.saturating_add(DIP17_GAP_LIMIT),
        None => return make_platform_signer(seed_bytes, network),
    };
    from_seed_for_platform_addresses(
        seed_bytes,
        network,
        DEFAULT_ACCOUNT_INDEX_PUB,
        DEFAULT_KEY_CLASS_PUB,
        0..=ceiling,
    )
    .map_err(FrameworkError::from)
}

async fn sweep_one(
    manager: &Arc<PlatformWalletManager<HarnessPersister>>,
    bank: &BankWallet,
    bank_identity: &BankIdentity,
    hash: &WalletSeedHash,
    entry: &RegistryEntry,
    network: Network,
) -> FrameworkResult<SweepReport> {
    let seed_bytes: [u8; 64] = parse_seed_hex(&entry.seed_hex)?;
    // Create the wallet in the manager. When the SPV runtime restored
    // its persistent state across a process restart it may have already
    // re-registered this wallet, producing `WalletAlreadyExists`. That
    // is fine — retrieve the existing handle and continue sweeping.
    // Returning an error here would leave the orphan unswept and its
    // registry entry as `Failed`, causing the next startup to see the
    // same error in an infinite retry loop. (QA-T11 idempotent-sweep fix)
    let wallet = match manager
        .create_wallet_from_seed_bytes(
            network,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            None,
        )
        .await
    {
        Ok(w) => w,
        Err(PlatformWalletError::WalletAlreadyExists(_)) => {
            tracing::debug!(
                target: "platform_wallet::e2e::cleanup",
                wallet_id = %hex::encode(hash),
                "orphan sweep: wallet already registered in manager \
                 (SPV persistence across restart); retrieving existing handle"
            );
            manager.get_wallet(hash).await.ok_or_else(|| {
                FrameworkError::Cleanup(format!(
                    "wallet {} reported WalletAlreadyExists but get_wallet \
                     returned None — manager state inconsistent",
                    hex::encode(hash)
                ))
            })?
        }
        Err(err) => return Err(wallet_err(err)),
    };
    if wallet.wallet_id() != *hash {
        return Err(FrameworkError::Cleanup(format!(
            "registry hash mismatch for sweep: expected {} got {}",
            hex::encode(hash),
            hex::encode(wallet.wallet_id())
        )));
    }
    wallet.platform().initialize().await;
    wallet
        .platform()
        .sync_balances(None)
        .await
        .map_err(wallet_err)?;
    let signer = derive_sweep_pool_signer(&wallet, &seed_bytes, network).await?;

    let platform_version = wallet.sdk().version();
    let dust_gate = min_input_amount(platform_version);
    let total: Credits = wallet
        .platform()
        .addresses_with_balances()
        .await
        .iter()
        .map(|(_, credits)| credits)
        .sum();
    let disposition =
        platform_disposition(total, wallet.platform().p2pqkh_balance().proven, dust_gate);
    let mut report = SweepReport::default();
    if disposition.sweep {
        sweep_platform_addresses(
            &wallet,
            &signer,
            bank.primary_receive_address(),
            &mut report,
        )
        .await?;
    } else if disposition.dust > 0 {
        // Accept-dust policy (V27-004): residual is below
        // `min_input_amount`, so no transition we could build would
        // satisfy the protocol's per-input floor. Tracking the
        // abandoned amount on the report lets the summary log
        // surface the leak; the registry entry is dropped by the
        // caller (`sweep_orphans` / `teardown_one`) on the clean
        // branch.
        tracing::info!(
            target: "platform_wallet::e2e::cleanup",
            wallet_id = %hex::encode(hash),
            dust = disposition.dust,
            min_input = dust_gate,
            "orphan platform residual below sweep-fee minimum; abandoning dust"
        );
        report.dust_abandoned = report.dust_abandoned.saturating_add(disposition.dust);
    } else {
        tracing::debug!(
            wallet_id = %hex::encode(hash),
            total,
            min_input = dust_gate,
            "orphan platform total is zero; skipping"
        );
    }
    disposition.retain_unrecovered(hash, &mut report);
    sweep_identities_with_seed(
        &wallet,
        &seed_bytes,
        network,
        bank,
        bank_identity,
        &mut report,
    )
    .await?;
    sweep_core_addresses(
        &wallet,
        &seed_bytes,
        bank,
        &recorded_core_outstanding(hash, entry),
        &mut report,
    )
    .await?;
    sweep_unused_core_asset_locks(&wallet).await?;
    sweep_shielded(&wallet).await?;

    // Best-effort manager unregister so SPV stops tracking the
    // wallet's addresses on subsequent passes.
    if let Err(err) = manager.remove_wallet(hash).await {
        tracing::warn!(
            target: "platform_wallet::e2e::cleanup",
            wallet_id = %hex::encode(hash),
            error = %err,
            "manager unregister failed after sweep; wallet remains tracked"
        );
    }
    Ok(report)
}

/// Per-test teardown: drain back to bank, drop the registry entry
/// IFF the sweep's report is clean ([`SweepReport::has_failures`]),
/// then unregister from the manager. A failed broadcast or funds left
/// unrecovered keep the registry entry as [`EntryStatus::Failed`],
/// with its outstanding Core coins, so [`sweep_orphans`] retries; when
/// that entry cannot be saved, the error returns with the wallet still
/// registered. (QA-V26-006 — prior to
/// this the registry was removed unconditionally on the happy-path
/// branch even when an inner best-effort sweep silently logged-and-
/// continued, leaking the funds permanently.)
pub async fn teardown_one(
    manager: &Arc<PlatformWalletManager<HarnessPersister>>,
    bank: &BankWallet,
    bank_identity: &BankIdentity,
    registry: &PersistentTestWalletRegistry,
    test_wallet: &TestWallet,
) -> FrameworkResult<SweepReport> {
    test_wallet.sync_balances().await?;
    let sweep_signer = derive_sweep_pool_signer(
        test_wallet.platform_wallet(),
        &test_wallet.seed_bytes(),
        bank.network(),
    )
    .await?;
    let platform_version = test_wallet.platform_wallet().sdk().version();
    let dust_gate = min_input_amount(platform_version);
    // QA-004: hoist the address snapshot BEFORE the gate decision so both
    // the sum used for the gate check and the candidates passed into
    // `sweep_platform_addresses` come from the same `addresses_with_balances`
    // call. A concurrent test's `sync_balances` can inject foreign addresses
    // into the tracked pool between a gate-only `total_credits()` read and
    // the live `addresses_with_balances()` query inside the sweep, causing
    // the gate to pass on a wallet-owned sum while the sweep attempts (and
    // fails) to sign for a foreign address. Using one snapshot closes the
    // TOCTOU window entirely.
    let candidates: Vec<(PlatformAddress, Credits)> = test_wallet
        .platform_wallet()
        .platform()
        .addresses_with_balances()
        .await;
    let total: Credits = candidates.iter().map(|(_, v)| *v).sum();
    let disposition = platform_disposition(
        total,
        test_wallet
            .platform_wallet()
            .platform()
            .p2pqkh_balance()
            .proven,
        dust_gate,
    );
    let mut report = SweepReport::default();
    if disposition.sweep {
        sweep_platform_addresses_with_candidates(
            candidates,
            test_wallet.platform_wallet(),
            &sweep_signer,
            bank.primary_receive_address(),
            &mut report,
        )
        .await?;
    } else if disposition.dust > 0 {
        // Accept-dust policy (V27-004): see the matching arm in
        // [`sweep_one`]. Residual under `min_input_amount` is
        // unrecoverable without a bank top-up, so we abandon it
        // and drop the registry entry on the clean branch below.
        tracing::info!(
            target: "platform_wallet::e2e::cleanup",
            wallet_id = %hex::encode(test_wallet.id()),
            dust = disposition.dust,
            min_input = dust_gate,
            "test wallet residual below sweep-fee minimum; abandoning dust"
        );
        report.dust_abandoned = report.dust_abandoned.saturating_add(disposition.dust);
    } else {
        tracing::debug!(
            wallet_id = %hex::encode(test_wallet.id()),
            total,
            min_input = dust_gate,
            "test wallet total is zero; skipping platform sweep"
        );
    }
    disposition.retain_unrecovered(&test_wallet.id(), &mut report);
    sweep_identities_with_seed(
        test_wallet.platform_wallet(),
        &test_wallet.seed_bytes(),
        bank.network(),
        bank,
        bank_identity,
        &mut report,
    )
    .await?;
    sweep_core_addresses(
        test_wallet.platform_wallet(),
        &test_wallet.seed_bytes(),
        bank,
        &[],
        &mut report,
    )
    .await?;
    sweep_unused_core_asset_locks(test_wallet.platform_wallet()).await?;
    sweep_shielded(test_wallet.platform_wallet()).await?;

    if report.has_failures() {
        tracing::error!(
            target: "platform_wallet::e2e::cleanup",
            wallet_id = %hex::encode(test_wallet.id()),
            failure_count = report.broadcast_failures.len(),
            failures = ?report.broadcast_failures,
            unrecovered = ?report.unrecovered,
            "teardown had broadcast failures or unrecovered funds; flipping registry entry to Failed for \
             next-run sweep_orphans retry — funds remain stranded on this seed"
        );
        // The wallet stays registered when its outstanding coins were not
        // saved, so a retry of this teardown still sees them.
        if let Err(err) = settle_entry(
            registry,
            &test_wallet.id(),
            &report,
            super::funding_ledger::record_dust_abandoned,
        ) {
            tracing::error!(
                target: "platform_wallet::e2e::cleanup",
                wallet_id = %hex::encode(test_wallet.id()),
                error = %err,
                "failed to save the registry entry as Failed with its outstanding coins after \
                 a failed or incomplete sweep; the wallet stays registered for a retry"
            );
            return Err(err);
        }
        // Best-effort manager unregister still happens — the wallet
        // is no longer useful in-process even if its on-chain state
        // is dirty. Return Ok so tests that already passed don't
        // retroactively fail because of a sweep race; the loud
        // `error!` above + the persisted `Failed` registry entry
        // surface the leak to the operator and to next-run sweep.
        if let Err(err) = manager.remove_wallet(&test_wallet.id()).await {
            tracing::warn!(
                target: "platform_wallet::e2e::cleanup",
                wallet_id = %hex::encode(test_wallet.id()),
                error = %err,
                "manager unregister failed after teardown-with-failures"
            );
        }
        return Ok(report);
    }

    // Drop the registry entry first so an unregister failure
    // doesn't leak it; the wallet has no balance left to recover.
    settle_entry(
        registry,
        &test_wallet.id(),
        &report,
        super::funding_ledger::record_dust_abandoned,
    )?;
    if let Err(err) = manager.remove_wallet(&test_wallet.id()).await {
        tracing::warn!(
            target: "platform_wallet::e2e::cleanup",
            wallet_id = %hex::encode(test_wallet.id()),
            error = %err,
            "manager unregister failed after teardown; wallet remains tracked"
        );
    }
    Ok(report)
}

/// Settle the registry entry of the wallet `hash` after a sweep that
/// produced `report`: remove it when the report is clean, recording the
/// Platform dust it abandoned through `record_dust` (once, as only the
/// final sweep of a wallet removes its entry); otherwise keep it as
/// [`EntryStatus::Failed`] with the Core coins still outstanding.
fn settle_entry(
    registry: &PersistentTestWalletRegistry,
    hash: &WalletSeedHash,
    report: &SweepReport,
    record_dust: impl FnOnce(Credits),
) -> FrameworkResult<()> {
    if report.has_failures() {
        return registry.keep_failed(hash, &report.core_outstanding);
    }
    registry.remove(hash)?;
    record_dust(report.dust_abandoned);
    Ok(())
}

/// The Core coins an earlier sweep left outstanding on the wallet of
/// `entry`; an unreadable one is skipped with a warning.
fn recorded_core_outstanding(hash: &WalletSeedHash, entry: &RegistryEntry) -> Vec<OutPoint> {
    entry
        .core_outstanding
        .iter()
        .filter_map(|raw| {
            raw.parse()
                .inspect_err(|err| {
                    tracing::warn!(
                        target: "platform_wallet::e2e::cleanup",
                        wallet_id = %hex::encode(hash),
                        outpoint = raw,
                        error = %err,
                        "orphan sweep: unreadable outstanding Core coin in the registry; skipped"
                    );
                })
                .ok()
        })
        .collect()
}

/// Parse the registry's hex-encoded 64-byte seed. Bad length /
/// non-hex surfaces as [`FrameworkError::Cleanup`] so the entry
/// is marked failed rather than panicking the sweep.
fn parse_seed_hex(hex_str: &str) -> FrameworkResult<[u8; 64]> {
    let bytes = hex::decode(hex_str)
        .map_err(|err| FrameworkError::Cleanup(format!("invalid seed hex: {err}")))?;
    let arr: [u8; 64] = bytes.try_into().map_err(|v: Vec<u8>| {
        FrameworkError::Cleanup(format!("seed hex length {} != 64", v.len()))
    })?;
    Ok(arr)
}

fn wallet_err(err: PlatformWalletError) -> FrameworkError {
    FrameworkError::Wallet(err.to_string())
}

/// What a sweep does with a wallet's Platform credits.
#[derive(Debug, PartialEq, Eq)]
struct PlatformDisposition {
    /// The `P2pkh` credits reach the sweep gate: sweep them.
    sweep: bool,
    /// `P2pkh` credits below the gate, abandoned as dust.
    dust: Credits,
    /// Proven `P2pqkh` credits, which the harness does not spend: they
    /// keep the registry entry.
    unrecovered: Credits,
}

/// The disposition of `p2pkh_total` credits on a wallet's `P2pkh`
/// addresses, swept once they reach `dust_gate`, and of `p2pqkh_proven`
/// on its post-quantum addresses, which the harness does not spend.
fn platform_disposition(
    p2pkh_total: Credits,
    p2pqkh_proven: Credits,
    dust_gate: Credits,
) -> PlatformDisposition {
    let sweep = p2pkh_total >= dust_gate;
    PlatformDisposition {
        sweep,
        dust: if sweep { 0 } else { p2pkh_total },
        unrecovered: p2pqkh_proven,
    }
}

impl PlatformDisposition {
    /// Keep the entry of the wallet `wallet_id` on `report` while it
    /// holds post-quantum credits the harness does not sweep.
    fn retain_unrecovered(&self, wallet_id: &WalletSeedHash, report: &mut SweepReport) {
        if self.unrecovered == 0 {
            return;
        }
        tracing::warn!(
            target: "platform_wallet::e2e::cleanup",
            wallet_id = %hex::encode(wallet_id),
            credits = self.unrecovered,
            "platform sweep: credits on post-quantum addresses the harness does not \
             sweep; entry retained"
        );
        report.unrecovered.push(format!(
            "platform[{}]: {} credits on post-quantum addresses the harness does not sweep",
            hex::encode(wallet_id),
            self.unrecovered
        ));
    }
}

/// Drain every recoverable platform address back to `bank_addr` in a
/// single transition. Fetches the address snapshot internally; prefer
/// [`sweep_platform_addresses_with_candidates`] when the caller has
/// already snapshotted `addresses_with_balances` (e.g. `teardown_one`
/// for the QA-004 TOCTOU fix).
///
/// Tests that distribute funds across multiple addresses (PA-004b
/// dust-boundary, PA-009 min-input) leave change on every spent
/// address; the sweep must walk the full balance map. Addresses
/// below `min_input_amount` are intentionally skipped — the protocol
/// rejects any transition that includes a sub-floor input, and
/// sweeping a dust address is impossible by definition.
async fn sweep_platform_addresses<S>(
    wallet: &Arc<PlatformWallet>,
    signer: &S,
    bank_addr: &PlatformAddress,
    report: &mut SweepReport,
) -> FrameworkResult<()>
where
    S: Signer<PlatformAddress> + Send + Sync,
{
    let candidates = wallet.platform().addresses_with_balances().await;
    sweep_platform_addresses_with_candidates(candidates, wallet, signer, bank_addr, report).await
}

/// Inner sweep implementation that operates on a pre-built candidates
/// snapshot. Called by [`sweep_platform_addresses`] (which builds the
/// snapshot itself) and by [`teardown_one`] (which hoists the snapshot
/// before the gate check to avoid the QA-004 TOCTOU window).
async fn sweep_platform_addresses_with_candidates<S>(
    candidates: Vec<(PlatformAddress, Credits)>,
    wallet: &Arc<PlatformWallet>,
    signer: &S,
    bank_addr: &PlatformAddress,
    report: &mut SweepReport,
) -> FrameworkResult<()>
where
    S: Signer<PlatformAddress> + Send + Sync,
{
    let platform_version = wallet.sdk().version();
    let SweepPlan {
        inputs,
        skipped_dust,
        ..
    } = build_sweep_plan(&candidates, platform_version);

    if !skipped_dust.is_empty() {
        let stranded: Credits = skipped_dust.iter().map(|(_, v)| *v).sum();
        tracing::warn!(
            target: "platform_wallet::e2e::cleanup",
            wallet_id = %hex::encode(wallet.wallet_id()),
            stranded_count = skipped_dust.len(),
            stranded_total = stranded,
            min_input = min_input_amount(platform_version),
            "sweep skipping addresses below min_input_amount"
        );
    }

    if inputs.is_empty() {
        tracing::debug!(
            target: "platform_wallet::e2e::cleanup",
            wallet_id = %hex::encode(wallet.wallet_id()),
            "sweep_platform_addresses: no recoverable inputs; nothing to sweep"
        );
        return Ok(());
    }

    let total: Credits = inputs.values().sum();
    let estimated_fee =
        AddressFundsTransferTransition::estimate_min_fee(inputs.len(), 1, platform_version);
    if total <= estimated_fee {
        tracing::warn!(
            target: "platform_wallet::e2e::cleanup",
            wallet_id = %hex::encode(wallet.wallet_id()),
            total,
            estimated_fee,
            "sweep_platform_addresses: Σ recoverable ≤ estimated fee; skipping"
        );
        return Ok(());
    }

    let outputs: BTreeMap<PlatformAddress, Credits> =
        std::iter::once((*bank_addr, total)).collect();
    let fee_strategy = vec![AddressFundsFeeStrategyStep::ReduceOutput(0)];

    tracing::debug!(
        target: "platform_wallet::e2e::cleanup",
        wallet_id = %hex::encode(wallet.wallet_id()),
        total,
        input_count = inputs.len(),
        "sweep_platform_addresses: ReduceOutput(0) sweep"
    );

    report.had_funds_to_recover = true;
    match wallet
        .platform()
        .transfer(
            super::wallet_factory::DEFAULT_ACCOUNT_INDEX_PUB,
            InputSelection::Explicit(inputs),
            outputs.into_iter().collect(),
            fee_strategy,
            Some(platform_version),
            signer,
        )
        .await
    {
        Ok(_) => {
            super::funding_ledger::record_platform_recovered(total);
            report.broadcasts_succeeded = report.broadcasts_succeeded.saturating_add(1);
        }
        Err(err) => {
            tracing::warn!(
                target: "platform_wallet::e2e::cleanup",
                wallet_id = %hex::encode(wallet.wallet_id()),
                error = %err,
                "sweep_platform_addresses: broadcast failed (residual may be below sweep fee); \
                 retaining registry entry for sweep_orphans retry"
            );
            report.broadcast_failures.push(format!(
                "platform[{}]: {}",
                hex::encode(wallet.wallet_id()),
                err
            ));
        }
    }
    Ok(())
}

/// Result of partitioning the wallet's per-address balances into a
/// recoverable input set and the dust set that falls below the
/// per-input protocol floor. Output by [`build_sweep_plan`].
#[derive(Debug, Default, PartialEq, Eq)]
struct SweepPlan {
    inputs: BTreeMap<PlatformAddress, Credits>,
    skipped_dust: Vec<(PlatformAddress, Credits)>,
}

/// Pure helper: split per-address balances into sweep inputs (balance
/// ≥ `min_input_amount`) and the dust set that would be rejected as
/// a sub-floor input. Empty / zero balances are dropped silently.
fn build_sweep_plan(
    candidates: &[(PlatformAddress, Credits)],
    platform_version: &PlatformVersion,
) -> SweepPlan {
    let floor = min_input_amount(platform_version);
    let mut inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    let mut skipped_dust: Vec<(PlatformAddress, Credits)> = Vec::new();
    for (addr, balance) in candidates {
        if *balance == 0 {
            continue;
        }
        if *balance >= floor {
            inputs.insert(*addr, *balance);
        } else {
            skipped_dust.push((*addr, *balance));
        }
    }
    SweepPlan {
        inputs,
        skipped_dust,
    }
}

/// Drain identity credit balances back to the bank's Platform address
/// by broadcasting a `transfer_credits_to_addresses` state transition
/// for each non-empty identity owned by `wallet`.
///
/// Operates in two phases:
///
/// 1. Walk DIP-9 identity indices `0..IDENTITY_DISCOVERY_GAP` calling
///    `load_identity_by_index` so the wallet's `IdentityManager` is
///    populated with every identity reachable from `seed_bytes`. This
///    matters for the orphan-recovery path where the
///    just-reconstructed wallet has an empty manager — without
///    discovery the sweep would observe nothing.
/// 2. Iterate every identity in the manager whose `wallet_id` matches
///    `wallet.wallet_id()` and whose balance is at least
///    [`IDENTITY_SWEEP_FLOOR`]. For each, build a
///    [`SeedBackedIdentitySigner`] at that DIP-9 slot and issue a
///    `transfer_credits_to_addresses_with_external_signer(..,
///    outputs = {bank_addr: amount}, ..)`. The bank's Platform address
///    is the single Platform-side funding pool — see
///    [`super::bank_rebalance`] for the design contract.
///
/// The sweep skips the bank identity itself — a wallet that happens to
/// own the bank identity would otherwise self-transfer back into the
/// same pool we just drained. `bank_identity` is retained as a parameter
/// for that skip + log context; the destination is the bank's
/// Platform address ([`BankWallet::primary_receive_address`]), not the
/// bank identity.
/// Skips identities whose balance is below
/// [`IDENTITY_SWEEP_FLOOR`] — the network-level transfer fee is
/// non-negligible, so attempting to drain dust just burns more
/// credits than it recovers.
///
/// Best-effort: per-identity failures are logged and the loop
/// continues. The caller treats `Ok(())` as "we tried"; the next-run
/// orphan sweep will retry whatever stayed behind.
async fn sweep_identities_with_seed(
    wallet: &Arc<PlatformWallet>,
    seed_bytes: &[u8; 64],
    network: Network,
    bank: &BankWallet,
    bank_identity: &BankIdentity,
    report: &mut SweepReport,
) -> FrameworkResult<()> {
    // Registration downgrades the wallet to external-signable (no in-process
    // key), so the resident derive fails with "External signable wallet has no
    // private key". Probe from the seed instead.

    // Phase 1 — discovery walk.
    for identity_index in 0..IDENTITY_DISCOVERY_GAP {
        match wallet
            .identity()
            .load_identity_by_index_from_seed(identity_index, seed_bytes)
            .await
        {
            Ok(Some(_)) => {
                tracing::debug!(
                    target: "platform_wallet::e2e::cleanup",
                    wallet_id = %hex::encode(wallet.wallet_id()),
                    identity_index,
                    "identity sweep: discovered identity at DIP-9 index"
                );
            }
            Ok(None) => {}
            Err(err) => tracing::debug!(
                target: "platform_wallet::e2e::cleanup",
                wallet_id = %hex::encode(wallet.wallet_id()),
                identity_index,
                error = %err,
                "identity sweep: discovery probe failed; continuing"
            ),
        }
    }

    // Phase 2 — collect (identity_id, cached_balance, registration_index)
    // tuples under a short read lock so we don't hold the wallet
    // manager lock across SDK round-trips. The cached balance is kept
    // only for diagnostic logging — the authoritative value used for
    // the floor check and amount computation is refetched from chain
    // below (the cache reflects the last seen balance, typically
    // post-funding / post-registration, and goes stale once the test
    // body runs state transitions like `data_contract_create` or token
    // ops; using it leads to over-amount sweep transfers that the
    // chain rejects with `IdentityInsufficientBalance`).
    let wallet_id = wallet.wallet_id();
    let candidates: Vec<(Identifier, Credits, u32)> = {
        let state = wallet.state().await;
        let mut out = Vec::new();
        if let Some(by_index) = state.identity_manager.wallet_identities.get(&wallet_id) {
            for (idx, managed) in by_index.iter() {
                use dpp::identity::accessors::IdentityGettersV0;
                let id = managed.identity.id();
                let balance = managed.identity.balance();
                if id == bank_identity.id {
                    continue;
                }
                out.push((id, balance, *idx));
            }
        }
        out
    };

    let sdk = wallet.sdk();
    for (identity_id, cached_balance, identity_index) in candidates {
        // Refresh the balance from chain. Lightweight balance-only
        // query — full `Identity::fetch` would also work but is
        // heavier and we only need the credits value.
        let balance: Credits = match IdentityBalance::fetch(sdk, identity_id).await {
            Ok(Some(b)) => b,
            Ok(None) => {
                tracing::warn!(
                    target: "platform_wallet::e2e::cleanup",
                    wallet_id = %hex::encode(wallet_id),
                    %identity_id,
                    identity_index,
                    cached_balance,
                    "identity sweep: chain reports identity absent; skipping"
                );
                continue;
            }
            Err(err) => {
                tracing::warn!(
                    target: "platform_wallet::e2e::cleanup",
                    wallet_id = %hex::encode(wallet_id),
                    %identity_id,
                    identity_index,
                    cached_balance,
                    error = %err,
                    "identity sweep: balance refresh failed; skipping identity"
                );
                continue;
            }
        };

        // Surface material divergence between the local cache and the
        // chain so future investigations of "where did the credits
        // go?" have a breadcrumb.
        let delta = cached_balance.abs_diff(balance);
        if delta > IDENTITY_BALANCE_REFRESH_LOG_THRESHOLD {
            tracing::info!(
                target: "platform_wallet::e2e::cleanup",
                wallet_id = %hex::encode(wallet_id),
                %identity_id,
                identity_index,
                cached_balance,
                chain_balance = balance,
                delta,
                "identity sweep: cached balance diverged from chain; using chain value"
            );
        }

        if balance < IDENTITY_SWEEP_FLOOR {
            tracing::debug!(
                target: "platform_wallet::e2e::cleanup",
                wallet_id = %hex::encode(wallet_id),
                %identity_id,
                identity_index,
                balance,
                floor = IDENTITY_SWEEP_FLOOR,
                "identity sweep: balance below floor; skipping"
            );
            continue;
        }

        let signer = match SeedBackedIdentitySigner::new(seed_bytes, network, identity_index) {
            Ok(s) => s,
            Err(err) => {
                tracing::warn!(
                    target: "platform_wallet::e2e::cleanup",
                    wallet_id = %hex::encode(wallet_id),
                    %identity_id,
                    identity_index,
                    error = %err,
                    "identity sweep: signer build failed; skipping identity"
                );
                continue;
            }
        };

        // Reserve a credit headroom for the CreditTransfer fee. The
        // exact fee is protocol-version-dependent; subtract the floor
        // (~30M, sized well above empirical fee on testnet) so the
        // transition has room to land without
        // "InsufficientIdentityBalance".
        let amount = balance.saturating_sub(IDENTITY_SWEEP_FEE_RESERVE);
        if amount == 0 {
            continue;
        }

        let outputs: BTreeMap<PlatformAddress, Credits> =
            std::iter::once((*bank.primary_receive_address(), amount)).collect();

        report.had_funds_to_recover = true;
        match wallet
            .identity()
            .transfer_credits_to_addresses_with_external_signer(
                &identity_id,
                outputs,
                &signer,
                None,
            )
            .await
        {
            Ok(_new_balance) => {
                tracing::info!(
                    target: "platform_wallet::e2e::cleanup",
                    wallet_id = %hex::encode(wallet_id),
                    %identity_id,
                    identity_index,
                    amount,
                    bank_identity_id = %bank_identity.id,
                    "identity sweep: drained credits to bank Platform address"
                );
                report.broadcasts_succeeded = report.broadcasts_succeeded.saturating_add(1);
                report.swept_identity_credits =
                    report.swept_identity_credits.saturating_add(amount);
                super::funding_ledger::record_identity_recovered(amount);
            }
            Err(err) => {
                tracing::warn!(
                    target: "platform_wallet::e2e::cleanup",
                    wallet_id = %hex::encode(wallet_id),
                    %identity_id,
                    identity_index,
                    amount,
                    error = %err,
                    "identity sweep: transfer_to_addresses failed; entry retained"
                );
                report.broadcast_failures.push(format!(
                    "identity[{} idx={}]: {}",
                    identity_id, identity_index, err
                ));
            }
        }
    }
    Ok(())
}

/// Upper bound (exclusive) on DIP-9 identity indices probed during
/// orphan recovery. Conservative — DIP-17's gap-limit is 20 for
/// addresses; identities are far rarer per wallet, so 8 covers
/// every realistic test pattern with room to spare while keeping
/// the discovery cost bounded.
const IDENTITY_DISCOVERY_GAP: u32 = 8;

/// Below this balance the sweep refuses to broadcast a
/// `transfer_credits_to_addresses` transition — protocol-level
/// transfer fees would consume most of the would-be transferred
/// amount. Calibrated against observed testnet realized fees (~100M
/// for a single-output transfer) with headroom; the DPP
/// `state_transition_min_fees` schedule covers only base fees and
/// excludes dynamic per-output storage costs (proof tree updates,
/// signature verification) that dominate on testnet, so a
/// chain-schedule-derived floor would let broadcasts through at fee
/// levels the chain rejects with `IdentityInsufficientBalance`.
/// Identities below this floor are abandoned for the duration of the
/// run; future sweeps may pick them up once natural chain activity
/// nudges them above the floor.
pub const IDENTITY_SWEEP_FLOOR: Credits = 50_000_000;

/// Headroom reserved for the on-chain fee when computing the
/// `CreditTransfer` amount. Protocol returns a typed
/// `InsufficientIdentityBalance` if the requested amount plus fee
/// exceeds the identity's balance, so the reserve must comfortably
/// exceed the chain-time fee. Calibrated against observed testnet
/// fees (~12-15M base + dynamic per-output costs).
pub const IDENTITY_SWEEP_FEE_RESERVE: Credits = 30_000_000;

/// `|cached - chain| > THRESHOLD` triggers an INFO-level breadcrumb
/// during the sweep so we can spot caches that have gone materially
/// stale (e.g. the TK-cohort silent leak — owner cache holds the
/// ~35B post-funding value while the chain holds ~14.5B after
/// `data_contract_create` + token ops). 100M is well above ordinary
/// fee-tick noise yet small enough to flag suspicious gaps.
const IDENTITY_BALANCE_REFRESH_LOG_THRESHOLD: Credits = 100_000_000;

/// The standard Core accounts the harness funds and spends from, each at
/// index 0: BIP-44, which every test uses, and the legacy BIP-32 account
/// CR-004 exercises.
const SWEPT_CORE_ACCOUNTS: [(StandardAccountType, AccountTypePreference); 2] = [
    (
        StandardAccountType::BIP44Account,
        AccountTypePreference::BIP44,
    ),
    (
        StandardAccountType::BIP32Account,
        AccountTypePreference::BIP32,
    ),
];

/// At or below this balance of final coins in [`SWEPT_CORE_ACCOUNTS`] the
/// Core sweep sends nothing: a balance of a few spend fees would mostly
/// burn as fee, and the recovered amount is meaningless.
const CORE_SWEEP_DUST_FLOOR: u64 = 100_000;

/// Looks at a wallet's coins a Core sweep plan takes before giving up on
/// a consistent view of them ([`CoreSweepPlan::of_with`]).
const CORE_PLAN_ATTEMPTS: usize = 3;

/// A coin of one of the [`SWEPT_CORE_ACCOUNTS`] as one look at the wallet
/// saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CoreCoin {
    pub(crate) account: StandardAccountType,
    pub(crate) outpoint: OutPoint,
    pub(crate) value: u64,
    /// Final (confirmed or InstantSend locked) and not locked by the
    /// wallet: a sweep can spend it now.
    pub(crate) spendable: bool,
}

/// The coins of `wallet`'s [`SWEPT_CORE_ACCOUNTS`], all from one look.
async fn core_coins(wallet: &PlatformWallet) -> Vec<CoreCoin> {
    let wm = wallet.wallet_manager().read().await;
    let Some(info) = wm.get_wallet_info(&wallet.wallet_id()) else {
        return Vec::new();
    };
    let accounts = &info.core_wallet.accounts;
    let mut coins = Vec::new();
    for (account_type, _) in SWEPT_CORE_ACCOUNTS {
        let account = match account_type {
            StandardAccountType::BIP44Account => {
                accounts.standard_bip44_accounts.get(&ChildIndex::ZERO)
            }
            StandardAccountType::BIP32Account => {
                accounts.standard_bip32_accounts.get(&ChildIndex::ZERO)
            }
        };
        coins.extend(account.into_iter().flat_map(|account| {
            account.utxos.values().map(move |utxo| CoreCoin {
                account: account_type,
                outpoint: utxo.outpoint,
                value: utxo.value(),
                spendable: (utxo.is_confirmed || utxo.is_instantlocked) && !utxo.is_locked,
            })
        }));
    }
    coins
}

/// What a Core sweep of a wallet's [`SWEPT_CORE_ACCOUNTS`] does, from one
/// consistent look at its coins.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct CoreSweepPlan {
    /// Per account, what its final coins send to one output net of the
    /// wallet's fee ([`core_sweep_amount`]), once the final coins of all
    /// the accounts exceed [`CORE_SWEEP_DUST_FLOOR`]; accounts with
    /// nothing to send are left out.
    pub(crate) sends: Vec<(StandardAccountType, u64)>,
    /// Coins no sweep can spend now, whatever their value: not final, or
    /// locked by the wallet. They keep the registry entry.
    pub(crate) pending: Vec<CoreCoin>,
    /// Coins an earlier sweep left outstanding that this look does not
    /// show (a Core view not synced yet, or none at all). They keep the
    /// registry entry.
    pub(crate) unseen: Vec<OutPoint>,
    /// The coins a send can spend now.
    pub(crate) spendable: Vec<CoreCoin>,
    /// Coins a look once the sends ran shows that this plan did not see and
    /// no send spent or returned: they arrived while the sends were built.
    /// They keep the registry entry.
    pub(crate) arrived: Vec<OutPoint>,
}

/// The coins one Core sweep send spent and the change it returned.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CoreSent {
    account: StandardAccountType,
    spent: Vec<OutPoint>,
    change: Vec<OutPoint>,
}

impl CoreSent {
    /// What `tx`, sent from `account` to `target`, spent and returned.
    pub(crate) fn of(account: StandardAccountType, tx: &Transaction, target: &Address) -> Self {
        let (txid, target) = (tx.txid(), target.script_pubkey());
        Self {
            account,
            spent: tx.input.iter().map(|input| input.previous_output).collect(),
            change: (0u32..)
                .zip(&tx.output)
                .filter(|(_, output)| output.script_pubkey != target)
                .map(|(vout, _)| OutPoint::new(txid, vout))
                .collect(),
        }
    }
}

impl CoreSweepPlan {
    /// The plan for `wallet`'s coins now, given the coins `recorded` as
    /// outstanding by an earlier sweep of the same wallet.
    pub(crate) async fn of(
        wallet: &Arc<PlatformWallet>,
        recorded: &[OutPoint],
    ) -> FrameworkResult<Self> {
        Self::of_with(wallet, recorded, |preference| {
            core_sweep_amount(wallet, preference)
        })
        .await
    }

    /// [`Self::of`] with the per-account amounts from `quote`. The wallet
    /// quotes under locks of its own, so the coins are looked at before
    /// and after: a coin turning final in between is planned again, and
    /// after [`CORE_PLAN_ATTEMPTS`] changing looks every coin is kept for a
    /// later sweep.
    pub(crate) async fn of_with<F, Fut>(
        wallet: &Arc<PlatformWallet>,
        recorded: &[OutPoint],
        mut quote: F,
    ) -> FrameworkResult<Self>
    where
        F: FnMut(AccountTypePreference) -> Fut,
        Fut: std::future::Future<Output = FrameworkResult<u64>>,
    {
        for _ in 0..CORE_PLAN_ATTEMPTS {
            let before = core_coins(wallet).await;
            let mut quotes = Vec::with_capacity(SWEPT_CORE_ACCOUNTS.len());
            for (account_type, preference) in SWEPT_CORE_ACCOUNTS {
                quotes.push((account_type, quote(preference).await?));
            }
            if core_coins(wallet).await == before {
                return Ok(Self::from_look(&before, &quotes, recorded));
            }
        }
        tracing::warn!(
            target: "platform_wallet::e2e::cleanup",
            wallet_id = %hex::encode(wallet.wallet_id()),
            attempts = CORE_PLAN_ATTEMPTS,
            "core sweep: coins kept changing while planning; keeping all for a later sweep"
        );
        let coins = core_coins(wallet).await;
        let unseen = unseen_coins(&coins, recorded);
        Ok(Self {
            pending: coins,
            unseen,
            ..Self::default()
        })
    }

    /// The plan for `coins`, all from one look, and the per-account
    /// `quotes` taken while they stood.
    fn from_look(
        coins: &[CoreCoin],
        quotes: &[(StandardAccountType, u64)],
        recorded: &[OutPoint],
    ) -> Self {
        let (spendable, pending): (Vec<CoreCoin>, Vec<CoreCoin>) =
            coins.iter().cloned().partition(|coin| coin.spendable);
        let final_balance: u64 = spendable.iter().map(|coin| coin.value).sum();
        let sends = if final_balance > CORE_SWEEP_DUST_FLOOR {
            quotes
                .iter()
                .copied()
                .filter(|(_, amount)| *amount > 0)
                .collect()
        } else {
            Vec::new()
        };
        Self {
            sends,
            pending,
            unseen: unseen_coins(coins, recorded),
            spendable,
            arrived: Vec::new(),
        }
    }

    /// Note the coins of `after`, a look once the `sent` sends ran, that
    /// arrived since this plan's look ([`Self::arrived`]).
    fn note_arrived(&mut self, after: &[CoreCoin], sent: &[CoreSent]) {
        let arrived = after
            .iter()
            .map(|coin| coin.outpoint)
            .filter(|outpoint| {
                !self
                    .pending
                    .iter()
                    .chain(&self.spendable)
                    .any(|coin| coin.outpoint == *outpoint)
                    && !self.unseen.contains(outpoint)
                    && !sent
                        .iter()
                        .any(|send| send.spent.contains(outpoint) || send.change.contains(outpoint))
            })
            .collect();
        self.arrived = arrived;
    }

    /// The coins still outstanding once the sends ran, the sends from the
    /// `failed` accounts keeping theirs: pending, unseen and arrived coins,
    /// and the spendable coins of those accounts, less the coins the `sent`
    /// sends spent, and the coins those sends left ([`Self::left_by`]).
    /// Spendable coins no send spends (below the floor, or not worth their
    /// fee) are abandoned.
    pub(crate) fn outstanding(
        &self,
        failed: &[StandardAccountType],
        sent: &[CoreSent],
    ) -> Vec<OutPoint> {
        self.pending
            .iter()
            .chain(
                self.spendable
                    .iter()
                    .filter(|coin| failed.contains(&coin.account)),
            )
            .map(|coin| coin.outpoint)
            .chain(self.unseen.iter().copied())
            .chain(self.arrived.iter().copied())
            .filter(|outpoint| !sent.iter().any(|send| send.spent.contains(outpoint)))
            .chain(sent.iter().flat_map(|send| self.left_by(send)))
            .collect()
    }

    /// The coins `send` left in the wallet: the spendable coins of its
    /// account it did not spend, and its change. A coin that turns final or
    /// shows between this plan and the send's selection can be spent in
    /// place of the planned ones.
    fn left_by(&self, send: &CoreSent) -> Vec<OutPoint> {
        self.spendable
            .iter()
            .filter(|coin| coin.account == send.account && !send.spent.contains(&coin.outpoint))
            .map(|coin| coin.outpoint)
            .chain(send.change.iter().copied())
            .collect()
    }

    /// Record on `report` the coins of the wallet `wallet_id` still
    /// outstanding after the sends from the `failed` accounts, keeping
    /// its registry entry while there are any.
    fn record_outstanding(
        &self,
        wallet_id: &WalletSeedHash,
        failed: &[StandardAccountType],
        sent: &[CoreSent],
        report: &mut SweepReport,
    ) {
        for (account_type, _) in SWEPT_CORE_ACCOUNTS {
            let pending: Vec<&CoreCoin> = self
                .pending
                .iter()
                .filter(|coin| coin.account == account_type)
                .collect();
            if pending.is_empty() {
                continue;
            }
            let duffs: u64 = pending.iter().map(|coin| coin.value).sum();
            tracing::warn!(
                target: "platform_wallet::e2e::cleanup",
                wallet_id = %hex::encode(wallet_id),
                ?account_type,
                coins = pending.len(),
                duffs,
                "core sweep: coins not final or locked; entry retained for a later sweep"
            );
            report.unrecovered.push(format!(
                "core[{}] {account_type:?} 0: {duffs} duffs in {} coins not final or locked yet",
                hex::encode(wallet_id),
                pending.len()
            ));
        }
        if !self.unseen.is_empty() {
            tracing::warn!(
                target: "platform_wallet::e2e::cleanup",
                wallet_id = %hex::encode(wallet_id),
                unseen = ?self.unseen,
                "core sweep: coins an earlier sweep left outstanding are not in the wallet's \
                 Core view; entry retained until a sweep sees them"
            );
            report.unrecovered.push(format!(
                "core[{}]: {} outstanding coins not in the wallet's Core view",
                hex::encode(wallet_id),
                self.unseen.len()
            ));
        }
        if !self.arrived.is_empty() {
            tracing::warn!(
                target: "platform_wallet::e2e::cleanup",
                wallet_id = %hex::encode(wallet_id),
                arrived = ?self.arrived,
                "core sweep: coins arrived while the sweep sent; entry retained for a later sweep"
            );
            report.unrecovered.push(format!(
                "core[{}]: {} coins arrived during the sweep",
                hex::encode(wallet_id),
                self.arrived.len()
            ));
        }
        for send in sent {
            let left = self.left_by(send);
            if left.is_empty() {
                continue;
            }
            tracing::warn!(
                target: "platform_wallet::e2e::cleanup",
                wallet_id = %hex::encode(wallet_id),
                account_type = ?send.account,
                ?left,
                "core sweep: the send spent other coins than planned; the coins it left and \
                 its change are retained for a later sweep"
            );
            report.unrecovered.push(format!(
                "core[{}] {:?} 0: {} coins a send left behind",
                hex::encode(wallet_id),
                send.account,
                left.len()
            ));
        }
        report.core_outstanding = self.outstanding(failed, sent);
    }
}

/// The `recorded` coins `coins` does not show.
fn unseen_coins(coins: &[CoreCoin], recorded: &[OutPoint]) -> Vec<OutPoint> {
    recorded
        .iter()
        .filter(|outpoint| !coins.iter().any(|coin| coin.outpoint == **outpoint))
        .copied()
        .collect()
}

/// Drain the final Core coins of the wallet's [`SWEPT_CORE_ACCOUNTS`] to
/// the bank's primary BIP-44 receive address, one transaction per
/// account ([`CoreSweepPlan`]), and record on `report` the coins still
/// outstanding, `recorded` ones an earlier sweep left and ones a look
/// after the sends finds arrived included, which keep the registry entry
/// for a later sweep.
///
/// Best-effort: a failed send is logged at WARN and recorded on
/// `report`, so the registry entry is kept for a later retry, unless
/// a fresh look finds nothing left to send from that account
/// ([`core_sweep_failure_keeps_entry`]).
async fn sweep_core_addresses(
    wallet: &Arc<PlatformWallet>,
    seed: &[u8; 64],
    bank: &BankWallet,
    recorded: &[OutPoint],
    report: &mut SweepReport,
) -> FrameworkResult<()> {
    let mut plan = CoreSweepPlan::of(wallet, recorded).await?;
    let (mut failed, mut sent) = (Vec::new(), Vec::new());
    if plan.sends.is_empty() {
        tracing::debug!(
            target: "platform_wallet::e2e::cleanup",
            wallet_id = %hex::encode(wallet.wallet_id()),
            "core sweep: final coins at or below the dust floor or not worth their fee; \
             nothing to send"
        );
    } else {
        // Resolve the bank's primary Core receive address — the BIP-44
        // external index-0 address. Same target the bank uses for
        // incoming Core top-ups, so swept duffs land somewhere SPV tracks.
        let bank_core_addr = bank.primary_core_receive_address().await?;
        report.had_funds_to_recover = true;
        for &(account_type, amount) in &plan.sends {
            match core_send(wallet, seed, account_type, &bank_core_addr, amount).await {
                Ok(tx) => {
                    tracing::info!(
                        target: "platform_wallet::e2e::cleanup",
                        wallet_id = %hex::encode(wallet.wallet_id()),
                        ?account_type,
                        txid = %tx.txid(),
                        amount,
                        bank_core_addr = %bank_core_addr,
                        "core sweep: drained Core duffs to bank"
                    );
                    report.broadcasts_succeeded = report.broadcasts_succeeded.saturating_add(1);
                    super::funding_ledger::record_core_recovered(amount);
                    sent.push(CoreSent::of(account_type, &tx, &bank_core_addr));
                }
                // A drain-class error is benign only when a sibling step or run
                // has spent the coins since the amount was worked out: a fresh
                // look must find nothing left to send. Otherwise the registry
                // keeps the entry so a later run recovers the funds.
                Err(err)
                    if !core_sweep_failure_keeps_entry(
                        &err,
                        core_sweep_amount(wallet, account_preference(account_type))
                            .await
                            .unwrap_or(amount),
                    ) =>
                {
                    tracing::warn!(
                        target: "platform_wallet::e2e::cleanup",
                        wallet_id = %hex::encode(wallet.wallet_id()),
                        ?account_type,
                        amount,
                        error = %err,
                        "core sweep: the coins were spent elsewhere; nothing left to send"
                    );
                }
                Err(err) => {
                    tracing::warn!(
                        target: "platform_wallet::e2e::cleanup",
                        wallet_id = %hex::encode(wallet.wallet_id()),
                        ?account_type,
                        amount,
                        error = %err,
                        "core sweep: broadcast failed with non-drain error; entry retained"
                    );
                    report.broadcast_failures.push(format!(
                        "core[{}] {account_type:?} 0: {}",
                        hex::encode(wallet.wallet_id()),
                        err
                    ));
                    failed.push(account_type);
                }
            }
        }
    }
    plan.note_arrived(&core_coins(wallet).await, &sent);
    plan.record_outstanding(&wallet.wallet_id(), &failed, &sent, report);
    Ok(())
}

/// The transaction-building preference that funds from `account_type`.
fn account_preference(account_type: StandardAccountType) -> AccountTypePreference {
    match account_type {
        StandardAccountType::BIP44Account => AccountTypePreference::BIP44,
        StandardAccountType::BIP32Account => AccountTypePreference::BIP32,
    }
}

/// What the bank can recover from `wallet`'s `preference` account 0, the
/// account [`core_send`] spends: the wallet's own figure for sending its
/// final coins to one output, net of the fee spending them costs.
pub(crate) async fn core_sweep_amount(
    wallet: &Arc<PlatformWallet>,
    preference: AccountTypePreference,
) -> FrameworkResult<u64> {
    wallet
        .core()
        .pooled_max_sendable(&[preference], 0, None)
        .await
        .map_err(wallet_err)
}

/// Whether a failed Core sweep keeps the wallet's registry entry: every
/// failure does, except a drain-class one ([`is_core_drain_class`])
/// after which nothing is left to send (`sendable_now`, a fresh
/// [`core_sweep_amount`]).
fn core_sweep_failure_keeps_entry(err: &FrameworkError, sendable_now: u64) -> bool {
    !(is_core_drain_class(err) && sendable_now == 0)
}

/// Classify whether a Core-sweep failure is a benign "address already
/// drained" / "below coin-selection floor" condition that the
/// best-effort teardown should swallow rather than panic on.
///
/// Matches the substrings produced by the wallet's coin-selection /
/// fee-builder error paths when the Core UTXO set has been emptied by
/// a sibling cleanup step (the identity-credit sweep can move funds
/// off-chain into Platform credits, which an immediately-following
/// Core sweep then sees as "no UTXOs"). Substring matching is
/// deliberate: the underlying error type chain wraps these in
/// `Wallet("Transaction building failed: ...")` so we can't pattern
/// match a structured variant from outside the wallet crate.
fn is_core_drain_class(err: &FrameworkError) -> bool {
    let s = err.to_string();
    s.contains("No UTXOs available")
        || s.contains("Insufficient balance")
        || s.contains("Insufficient funds")
        || s.contains("Coin selection error")
}

/// Consume unspent asset-lock outputs and refund their credits to the
/// bank. Noop until the asset-lock harness is wired up.
// TODO(rs-platform-wallet/e2e #asset-lock-sweep): walk the wallet's
// unused asset-lock proofs and either redeem-to-identity or burn back
// to bank-controlled core funds.
async fn sweep_unused_core_asset_locks(_wallet: &Arc<PlatformWallet>) -> FrameworkResult<()> {
    Ok(())
}

/// Drain the wallet's shielded note set to the bank's shielded address.
/// Noop until the shielded-prover harness is wired up.
// TODO(rs-platform-wallet/e2e #shielded-sweep): build a shield/unshield
// transition that empties the note set into a bank-controlled note.
async fn sweep_shielded(_wallet: &Arc<PlatformWallet>) -> FrameworkResult<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::bank::core_fee;
    use super::*;
    use key_wallet::wallet::managed_wallet_info::fee::estimate_tx_size;

    fn addr(byte: u8) -> PlatformAddress {
        PlatformAddress::P2pkh([byte; 20])
    }

    /// Mixed: one above the floor, one dust. The above-floor address
    /// becomes the only input; the dust is reported as stranded.
    #[test]
    fn build_sweep_plan_drops_dust_keeps_recoverable() {
        let pv = PlatformVersion::latest();
        let floor = min_input_amount(pv);
        let big = addr(0x01);
        let dust = addr(0x02);
        let candidates = vec![(big, floor + 100), (dust, floor.saturating_sub(1))];
        let plan = build_sweep_plan(&candidates, pv);
        assert_eq!(plan.inputs.len(), 1);
        assert_eq!(plan.inputs.get(&big).copied(), Some(floor + 100));
        assert_eq!(plan.skipped_dust, vec![(dust, floor.saturating_sub(1))]);
    }

    /// Both addresses above the floor: each becomes an input. This
    /// pins the multi-input sweep path that the original addr_1-only
    /// behaviour would have skipped.
    #[test]
    fn build_sweep_plan_keeps_two_above_floor() {
        let pv = PlatformVersion::latest();
        let floor = min_input_amount(pv);
        let a = addr(0x01);
        let b = addr(0x02);
        let candidates = vec![(a, floor + 1_000), (b, floor + 2_000)];
        let plan = build_sweep_plan(&candidates, pv);
        assert_eq!(plan.inputs.len(), 2);
        assert_eq!(plan.skipped_dust.len(), 0);
        let total: Credits = plan.inputs.values().sum();
        assert_eq!(total, 2 * floor + 3_000);
    }

    /// All addresses below the floor: no inputs, all marked dust.
    /// `sweep_platform_addresses` will short-circuit with no broadcast.
    #[test]
    fn build_sweep_plan_all_dust_yields_no_inputs() {
        let pv = PlatformVersion::latest();
        let floor = min_input_amount(pv);
        // Floor is small enough that this can fail on PlatformVersions
        // where it's at zero — guard against that pathology.
        if floor == 0 {
            return;
        }
        let a = addr(0x01);
        let b = addr(0x02);
        let candidates = vec![(a, floor - 1), (b, floor / 2)];
        let plan = build_sweep_plan(&candidates, pv);
        assert!(plan.inputs.is_empty());
        assert_eq!(plan.skipped_dust.len(), 2);
    }

    /// Zero balances are silently dropped from both buckets; they
    /// represent addresses already swept on a previous pass.
    #[test]
    fn build_sweep_plan_drops_zero_balances() {
        let pv = PlatformVersion::latest();
        let candidates = vec![(addr(0x01), 0), (addr(0x02), 0)];
        let plan = build_sweep_plan(&candidates, pv);
        assert!(plan.inputs.is_empty());
        assert!(plan.skipped_dust.is_empty());
    }

    /// Pin the [`SweepReport`] contract — `has_failures` must reflect
    /// the `broadcast_failures` vec. Pre-QA-V26-006 the helpers
    /// returned `Ok(())` after logging a warn, so a broadcast failure
    /// looked identical to a clean sweep and the registry was purged
    /// regardless. The new contract is: any non-empty
    /// `broadcast_failures` ⇒ `has_failures()` ⇒ `sweep_orphans` /
    /// `teardown_one` retain the entry as Failed.
    #[test]
    fn sweep_report_has_failures_tracks_broadcast_failures() {
        let mut report = SweepReport::default();
        assert!(!report.has_failures(), "default report is clean");
        report
            .broadcast_failures
            .push("identity[X idx=0]: foo".into());
        assert!(
            report.has_failures(),
            "any broadcast failure flips the flag"
        );
    }

    /// A failed Core sweep keeps the registry entry unless a
    /// drain-class failure leaves nothing to send.
    #[test]
    fn should_keep_the_entry_after_a_failed_core_sweep_that_leaves_funds() {
        let shortfall = FrameworkError::Wallet(
            "No spendable inputs in BIP44Account 0: Insufficient funds".into(),
        );
        assert!(core_sweep_failure_keeps_entry(&shortfall, 980_800));
        assert!(!core_sweep_failure_keeps_entry(&shortfall, 0));
        let rejected = FrameworkError::Wallet("transaction rejected by peers".into());
        assert!(core_sweep_failure_keeps_entry(&rejected, 0));
    }

    /// An orphan swept without failures counts as swept only when a
    /// broadcast succeeded, not when a sweep merely found funds.
    #[test]
    fn should_count_an_orphan_as_swept_only_after_a_successful_broadcast() {
        let mut summary = OrphanSweepSummary::default();
        summary.record_clean(&SweepReport {
            had_funds_to_recover: true,
            ..Default::default()
        });
        assert_eq!(
            (summary.swept_with_broadcast, summary.skipped_no_funds),
            (0, 1)
        );
        summary.record_clean(&SweepReport {
            had_funds_to_recover: true,
            broadcasts_succeeded: 1,
            ..Default::default()
        });
        assert_eq!(
            (summary.swept_with_broadcast, summary.skipped_no_funds),
            (1, 1)
        );
    }

    /// One confirmed 1,000,000-duff coin: the sweep sends what the
    /// wallet's builder accepts for one input and one output. The
    /// balance less a flat 10,000-duff reserve does not build, and a
    /// sweep that failed with the coin still there keeps its entry.
    #[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 4)]
    async fn should_sweep_a_single_coin_net_of_the_wallets_fee() {
        use super::super::offline_core::{funded_bip44_wallet, OFFLINE_SEED};
        use super::super::signer::SeedBackedCoreSigner;
        use key_wallet::wallet::managed_wallet_info::fee::estimate_tx_size;

        const COIN: u64 = 1_000_000;
        let (manager, wallet) = funded_bip44_wallet(&[COIN]).await;
        let fee = platform_wallet::core_fee_for_size(estimate_tx_size(1, 1, false) as u64)
            .expect("a fee");

        let amount = core_sweep_amount(&wallet, AccountTypePreference::BIP44)
            .await
            .expect("a sweep amount");
        assert_eq!(amount, COIN - fee);

        let bank = wallet
            .core()
            .next_receive_address_for_account(0)
            .await
            .expect("an address to sweep to");
        let signer = SeedBackedCoreSigner::new(OFFLINE_SEED, Network::Testnet);
        let sweep = |amount| platform_wallet::core_transaction_builder().add_output(&bank, amount);
        let sources = [AccountTypePreference::BIP44];
        let short = wallet
            .core()
            .finalize_transaction(sweep(COIN - 10_000), &sources, 0, &signer)
            .await;
        assert!(short.is_err(), "{short:?}");
        let built = wallet
            .core()
            .finalize_transaction(sweep(amount), &sources, 0, &signer)
            .await
            .expect("the sweep amount builds");
        assert_eq!(built.transaction().output.len(), 1);
        assert_eq!(built.fee(), fee);
        wallet.core().abandon_transaction(&built).await;

        let shortfall = FrameworkError::Wallet(format!(
            "{}",
            short.expect_err("the flat reserve falls short")
        ));
        let sendable_now = core_sweep_amount(&wallet, AccountTypePreference::BIP44)
            .await
            .expect("a sweep amount");
        assert!(core_sweep_failure_keeps_entry(&shortfall, sendable_now));

        let shutdown = manager.shutdown().await;
        assert!(shutdown.all_clean(), "manager teardown: {shutdown:?}");
    }

    /// CR-004 leaves its change on the legacy BIP-32 account 0 and
    /// nothing on BIP-44. The sweep plan, which teardown and the orphan
    /// sweep both run, sends final change from BIP-32 at an amount that
    /// builds there, and change not final yet keeps the entry.
    #[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 4)]
    async fn should_sweep_final_bip32_change_and_keep_the_entry_for_pending_change() {
        use super::super::offline_core::{funded_wallet, OFFLINE_SEED};
        use super::super::signer::SeedBackedCoreSigner;

        const CHANGE: u64 = 1_440_000;
        let fee = core_fee(estimate_tx_size(1, 1, false));

        let (manager, wallet) = funded_wallet(&[coin(BIP32, CHANGE, true)]).await;
        let plan = CoreSweepPlan::of(&wallet, &[]).await.expect("a sweep plan");
        assert_eq!(plan.sends, vec![(BIP32, CHANGE - fee)]);
        assert_eq!(plan.outstanding(&[], &[]), vec![]);
        let bank = wallet
            .core()
            .next_receive_address_for_account(0)
            .await
            .expect("an address to sweep to");
        let signer = SeedBackedCoreSigner::new(OFFLINE_SEED, Network::Testnet);
        let built = wallet
            .core()
            .finalize_transaction(
                platform_wallet::core_transaction_builder().add_output(&bank, CHANGE - fee),
                &[AccountTypePreference::BIP32],
                0,
                &signer,
            )
            .await
            .expect("the BIP-32 sweep builds");
        assert_eq!(built.transaction().output.len(), 1);
        let sent = [CoreSent::of(BIP32, built.transaction(), &bank)];
        wallet.core().abandon_transaction(&built).await;
        let mut report = SweepReport::default();
        plan.record_outstanding(&wallet.wallet_id(), &[], &sent, &mut report);
        assert!(!report.has_failures(), "{report:?}");
        shut_down(manager).await;

        let (manager, wallet) = funded_wallet(&[coin(BIP32, CHANGE, false)]).await;
        let plan = CoreSweepPlan::of(&wallet, &[]).await.expect("a sweep plan");
        assert_eq!(plan.sends, vec![]);
        let mut report = SweepReport::default();
        plan.record_outstanding(&wallet.wallet_id(), &[], &[], &mut report);
        assert!(report.has_failures(), "pending change keeps the entry");
        assert_eq!(report.core_outstanding.len(), 1);
        shut_down(manager).await;
    }

    const BIP44: StandardAccountType = StandardAccountType::BIP44Account;
    const BIP32: StandardAccountType = StandardAccountType::BIP32Account;

    fn coin(
        account: StandardAccountType,
        value: u64,
        is_final: bool,
    ) -> super::super::offline_core::OfflineCoin {
        super::super::offline_core::OfflineCoin {
            account,
            value,
            is_final,
        }
    }

    async fn shut_down(manager: PlatformWalletManager<HarnessPersister>) {
        let shutdown = manager.shutdown().await;
        assert!(shutdown.all_clean(), "manager teardown: {shutdown:?}");
    }

    /// A registry in a fresh temporary directory holding an entry for the
    /// offline wallet, with the directory and the file to reopen it from.
    async fn offline_registry() -> (
        tempfile::TempDir,
        std::path::PathBuf,
        PersistentTestWalletRegistry,
        WalletSeedHash,
    ) {
        use super::super::offline_core::{funded_wallet, OFFLINE_SEED};
        use super::super::wallet_factory::registry_entry_from_seed;

        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("test_wallets.json");
        let registry = PersistentTestWalletRegistry::open(path.clone()).expect("a registry");
        let (manager, wallet) = funded_wallet(&[]).await;
        let hash = wallet.wallet_id();
        shut_down(manager).await;
        registry
            .insert(hash, registry_entry_from_seed(&OFFLINE_SEED, None))
            .expect("an entry");
        (dir, path, registry, hash)
    }

    /// One Core sweep of the offline wallet holding `coins`, retrying what
    /// `registry` records for it, whose sends from the `failed` accounts
    /// fail. Whether it removed the entry.
    async fn sweep_offline(
        registry: &PersistentTestWalletRegistry,
        coins: &[super::super::offline_core::OfflineCoin],
        failed: &[StandardAccountType],
    ) -> bool {
        let (manager, wallet) = super::super::offline_core::funded_wallet(coins).await;
        let hash = wallet.wallet_id();
        let (_, entry) = registry
            .list_orphans()
            .into_iter()
            .find(|(entry_hash, _)| *entry_hash == hash)
            .expect("the wallet's entry");
        let plan = CoreSweepPlan::of(&wallet, &recorded_core_outstanding(&hash, &entry))
            .await
            .expect("a sweep plan");
        let mut report = SweepReport::default();
        plan.record_outstanding(&hash, failed, &[], &mut report);
        settle_entry(registry, &hash, &report, |_| {}).expect("a settled entry");
        shut_down(manager).await;
        registry.get_status(hash).is_none()
    }

    /// Teardown keeps the entry of a wallet whose BIP-32 change is
    /// pending, with that coin. The last guard's retry, whose Core view
    /// does not show the coin yet, keeps both; so does a retry after a
    /// restart while the change is pending, or after a failed send. Only
    /// a sweep that sends the final change removes the entry.
    #[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 4)]
    async fn should_keep_outstanding_change_through_a_retry_and_a_restart_until_a_sweep_spends_it()
    {
        const CHANGE: u64 = 1_440_000;
        let (_dir, path, registry, hash) = offline_registry().await;
        let outstanding = |registry: &PersistentTestWalletRegistry| {
            registry
                .list_orphans()
                .into_iter()
                .find(|(entry_hash, _)| *entry_hash == hash)
                .map(|(_, entry)| (entry.status, entry.core_outstanding))
        };

        assert!(!sweep_offline(&registry, &[coin(BIP32, CHANGE, false)], &[]).await);
        let kept = outstanding(&registry).expect("teardown keeps the entry");
        assert_eq!(kept.0, EntryStatus::Failed);
        assert_eq!(kept.1.len(), 1, "{kept:?}");

        assert!(
            !sweep_offline(&registry, &[], &[]).await,
            "last-guard retry"
        );
        assert_eq!(outstanding(&registry), Some(kept.clone()));

        let registry = PersistentTestWalletRegistry::open(path).expect("the registry again");
        assert_eq!(
            outstanding(&registry),
            Some(kept.clone()),
            "after a restart"
        );
        assert!(!sweep_offline(&registry, &[coin(BIP32, CHANGE, false)], &[]).await);
        assert!(!sweep_offline(&registry, &[coin(BIP32, CHANGE, true)], &[BIP32]).await);
        assert_eq!(outstanding(&registry), Some(kept));

        assert!(sweep_offline(&registry, &[coin(BIP32, CHANGE, true)], &[]).await);
    }

    /// A teardown whose write of the pending change fails keeps the coin in
    /// memory: the last guard's retry, whose Core view does not show it yet,
    /// keeps the entry and saves the coin once the registry is writable again.
    #[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 4)]
    async fn should_keep_pending_change_whose_first_write_failed_through_the_last_guard_retry() {
        const CHANGE: u64 = 1_440_000;
        let (_dir, path, registry, hash) = offline_registry().await;
        std::fs::remove_file(&path).expect("the registry file");
        std::fs::create_dir(&path).expect("a directory in the registry file's place");

        let (manager, wallet) =
            super::super::offline_core::funded_wallet(&[coin(BIP32, CHANGE, false)]).await;
        let plan = CoreSweepPlan::of(&wallet, &[]).await.expect("a sweep plan");
        let mut report = SweepReport::default();
        plan.record_outstanding(&hash, &[], &[], &mut report);
        shut_down(manager).await;
        assert_eq!(report.core_outstanding.len(), 1, "{report:?}");
        let failed = settle_entry(&registry, &hash, &report, |_| {});
        assert!(failed.is_err(), "the registry is not writable: {failed:?}");

        std::fs::remove_dir(&path).expect("the directory");
        assert!(
            !sweep_offline(&registry, &[], &[]).await,
            "last-guard retry"
        );
        let saved = PersistentTestWalletRegistry::open(path)
            .expect("the registry again")
            .list_orphans()
            .into_iter()
            .find(|(entry_hash, _)| *entry_hash == hash)
            .map(|(_, entry)| (entry.status, entry.core_outstanding));
        let kept: Vec<String> = report
            .core_outstanding
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(saved, Some((EntryStatus::Failed, kept)));
    }

    /// A coin that turns final, or first shows, after the plan and before
    /// the send selects its inputs can be the one the send spends, or one it
    /// leaves: the coins the send did not spend, its change included, stay
    /// outstanding and keep the entry through a retry whose Core view shows
    /// none of them; the coin it spent does not.
    #[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 4)]
    async fn should_keep_the_coins_a_send_did_not_spend_when_coins_change_after_the_plan() {
        use super::super::offline_core::{funded_wallet, OFFLINE_SEED};
        use super::super::signer::SeedBackedCoreSigner;
        use dashcore::hashes::Hash;
        use key_wallet::wallet::managed_wallet_info::coin_selection::SelectionStrategy;

        const SMALL: u64 = 1_000_000;
        const LARGE: u64 = 2_000_000;
        let fee = core_fee(estimate_tx_size(1, 1, false));
        let first = OutPoint::new(dashcore::Txid::from_byte_array([1; 32]), 0);
        let second = OutPoint::new(dashcore::Txid::from_byte_array([2; 32]), 0);
        for (case, seen, now) in [
            (
                "turns final",
                vec![coin(BIP44, SMALL, true), coin(BIP44, LARGE, false)],
                vec![coin(BIP44, SMALL, true), coin(BIP44, LARGE, true)],
            ),
            (
                "first shows",
                vec![coin(BIP44, SMALL, true)],
                vec![coin(BIP44, SMALL, true), coin(BIP44, LARGE, true)],
            ),
            (
                "arrives unselected",
                vec![coin(BIP44, LARGE, true)],
                vec![coin(BIP44, LARGE, true), coin(BIP44, SMALL, true)],
            ),
            (
                "arrives pending",
                vec![coin(BIP44, LARGE, true)],
                vec![coin(BIP44, LARGE, true), coin(BIP44, SMALL, false)],
            ),
        ] {
            let (_dir, path, registry, hash) = offline_registry().await;
            let amount = seen[0].value - fee;
            let (manager, wallet) = funded_wallet(&seen).await;
            let mut plan = CoreSweepPlan::of(&wallet, &[]).await.expect("a sweep plan");
            shut_down(manager).await;
            assert_eq!(plan.sends, vec![(BIP44, amount)], "{case}");

            let (manager, wallet) = funded_wallet(&now).await;
            let bank = wallet
                .core()
                .next_receive_address_for_account(0)
                .await
                .expect("an address to sweep to");
            let signer = SeedBackedCoreSigner::new(OFFLINE_SEED, Network::Testnet);
            let built = wallet
                .core()
                .finalize_transaction(
                    platform_wallet::core_transaction_builder()
                        .set_selection_strategy(SelectionStrategy::LargestFirst)
                        .add_output(&bank, amount),
                    &[AccountTypePreference::BIP44],
                    0,
                    &signer,
                )
                .await
                .expect("the sweep builds");
            let tx = built.transaction().clone();
            let after = core_coins(&wallet).await;
            wallet.core().abandon_transaction(&built).await;
            shut_down(manager).await;
            let (largest, other) = if now[0].value == LARGE {
                (first, second)
            } else {
                (second, first)
            };
            assert_eq!(
                tx.input
                    .iter()
                    .map(|input| input.previous_output)
                    .collect::<Vec<_>>(),
                vec![largest],
                "{case}"
            );
            let change = (0u32..)
                .zip(&tx.output)
                .filter(|(_, output)| output.script_pubkey != bank.script_pubkey())
                .map(|(vout, _)| OutPoint::new(tx.txid(), vout));
            let kept: Vec<OutPoint> = std::iter::once(other).chain(change).collect();

            let sent = [CoreSent::of(BIP44, &tx, &bank)];
            plan.note_arrived(&after, &sent);
            let mut report = SweepReport::default();
            plan.record_outstanding(&hash, &[], &sent, &mut report);
            assert_eq!(report.core_outstanding, kept, "{case}");
            settle_entry(&registry, &hash, &report, |_| {}).expect("a settled entry");
            assert!(
                !sweep_offline(&registry, &[], &[]).await,
                "{case}: retry with an empty Core view"
            );
            let saved = PersistentTestWalletRegistry::open(path)
                .expect("the registry again")
                .list_orphans()
                .into_iter()
                .find(|(entry_hash, _)| *entry_hash == hash)
                .map(|(_, entry)| entry.core_outstanding);
            let kept: Vec<String> = kept.iter().map(ToString::to_string).collect();
            assert_eq!(saved, Some(kept), "{case}");
        }
    }

    /// Mark every coin of the offline `wallet`'s standard accounts 0 as
    /// InstantSend locked, or not, as an SPV writer would between reads.
    async fn set_instant_locked(wallet: &PlatformWallet, locked: bool) {
        let mut wm = wallet.wallet_manager().write().await;
        let info = wm
            .get_wallet_info_mut(&wallet.wallet_id())
            .expect("the offline wallet");
        let accounts = &mut info.core_wallet.accounts;
        for account in accounts
            .standard_bip44_accounts
            .values_mut()
            .chain(accounts.standard_bip32_accounts.values_mut())
        {
            for utxo in account.utxos.values_mut() {
                utxo.is_instantlocked = locked;
            }
        }
    }

    /// A coin InstantSend locked right after its account was quoted, before
    /// the plan looks at its coins again, is planned again as the final
    /// coin it became, for either account; coins that keep changing are
    /// all kept for a later sweep.
    #[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 4)]
    async fn should_plan_again_when_a_coin_turns_final_while_planning() {
        use std::sync::atomic::{AtomicBool, Ordering};

        const VALUE: u64 = 1_000_000;
        let fee = core_fee(estimate_tx_size(1, 1, false));
        for account in [BIP44, BIP32] {
            let (manager, wallet) =
                super::super::offline_core::funded_wallet(&[coin(account, VALUE, false)]).await;
            let promoted = AtomicBool::new(false);
            let plan = CoreSweepPlan::of_with(&wallet, &[], |preference| {
                let (wallet, promoted) = (&wallet, &promoted);
                async move {
                    let amount = core_sweep_amount(wallet, preference).await;
                    if preference == account_preference(account)
                        && !promoted.swap(true, Ordering::SeqCst)
                    {
                        set_instant_locked(wallet, true).await;
                    }
                    amount
                }
            })
            .await
            .expect("a sweep plan");
            assert_eq!(plan.sends, vec![(account, VALUE - fee)], "{account:?}");
            assert_eq!(plan.outstanding(&[], &[]), vec![], "{account:?}");

            set_instant_locked(&wallet, false).await;
            let flips = AtomicBool::new(false);
            let plan = CoreSweepPlan::of_with(&wallet, &[], |preference| {
                let (wallet, flips) = (&wallet, &flips);
                async move {
                    if preference == AccountTypePreference::BIP44 {
                        let locked = !flips.fetch_xor(true, Ordering::SeqCst);
                        set_instant_locked(wallet, locked).await;
                    }
                    core_sweep_amount(wallet, preference).await
                }
            })
            .await
            .expect("a sweep plan");
            assert_eq!(plan.sends, vec![], "{account:?}");
            assert_eq!(plan.outstanding(&[], &[]).len(), 1, "{account:?}");
            shut_down(manager).await;
        }
    }

    /// A coin not final yet keeps the entry whatever its value, beside a
    /// final coin that sends or not.
    #[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 4)]
    async fn should_keep_the_entry_for_pending_coins_of_any_value() {
        use super::super::offline_core::funded_wallet;

        const FINAL: u64 = 1_000_000;
        let fee = core_fee(estimate_tx_size(1, 1, false));
        for value in [14_799, 14_800, 14_801] {
            let (manager, wallet) = funded_wallet(&[coin(BIP44, value, false)]).await;
            let plan = CoreSweepPlan::of(&wallet, &[]).await.expect("a sweep plan");
            assert_eq!(plan.sends, vec![], "{value}");
            assert_eq!(plan.outstanding(&[], &[]).len(), 1, "{value}");
            shut_down(manager).await;

            let (manager, wallet) =
                funded_wallet(&[coin(BIP44, FINAL, true), coin(BIP44, value, false)]).await;
            let plan = CoreSweepPlan::of(&wallet, &[]).await.expect("a sweep plan");
            assert_eq!(plan.sends, vec![(BIP44, FINAL - fee)], "{value}");
            let pending: Vec<OutPoint> = plan.pending.iter().map(|coin| coin.outpoint).collect();
            assert_eq!(plan.outstanding(&[], &[]), pending, "{value}");
            assert_eq!(pending.len(), 1, "{value}");
            shut_down(manager).await;
        }
    }

    /// The Core sweep sends nothing while the final coins of the swept
    /// accounts hold at most the dust floor, and records pending coins
    /// either way.
    #[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 4)]
    async fn should_send_only_above_the_core_dust_floor() {
        use super::super::offline_core::funded_wallet;

        let fee = core_fee(estimate_tx_size(1, 1, false));
        for (value, sends) in [
            (CORE_SWEEP_DUST_FLOOR, vec![]),
            (
                CORE_SWEEP_DUST_FLOOR + 1,
                vec![(BIP44, CORE_SWEEP_DUST_FLOOR + 1 - fee)],
            ),
        ] {
            let (manager, wallet) = funded_wallet(&[coin(BIP44, value, true)]).await;
            let plan = CoreSweepPlan::of(&wallet, &[]).await.expect("a sweep plan");
            assert_eq!(plan.sends, sends, "{value}");
            assert_eq!(plan.outstanding(&[], &[]), vec![], "{value}");
            shut_down(manager).await;
        }

        let (manager, wallet) =
            funded_wallet(&[coin(BIP44, 50_000, true), coin(BIP32, 30_000, false)]).await;
        let plan = CoreSweepPlan::of(&wallet, &[]).await.expect("a sweep plan");
        assert_eq!(plan.sends, vec![]);
        assert_eq!(plan.outstanding(&[], &[]).len(), 1);
        shut_down(manager).await;
    }

    /// Platform dust beside post-quantum credits is abandoned once: not by
    /// the teardown or the orphan retry that keep the entry, only by the
    /// sweep that removes it.
    #[tokio_shared_rt::test(shared, flavor = "multi_thread", worker_threads = 4)]
    async fn should_record_abandoned_dust_once_when_the_entry_is_removed() {
        const GATE: Credits = 100_000;
        const DUST: Credits = 1_000;
        let (_dir, _path, registry, hash) = offline_registry().await;
        let report = |p2pqkh| {
            let disposition = platform_disposition(DUST, p2pqkh, GATE);
            let mut report = SweepReport {
                dust_abandoned: disposition.dust,
                ..SweepReport::default()
            };
            disposition.retain_unrecovered(&hash, &mut report);
            report
        };

        let mut recorded = 0;
        for sweep in ["teardown", "orphan retry"] {
            settle_entry(&registry, &hash, &report(500_000_000), |dust| {
                recorded += dust
            })
            .expect("a settled entry");
            assert_eq!(
                registry.get_status(hash),
                Some(EntryStatus::Failed),
                "{sweep}"
            );
        }
        assert_eq!(recorded, 0);
        settle_entry(&registry, &hash, &report(0), |dust| recorded += dust)
            .expect("a settled entry");
        assert_eq!(registry.get_status(hash), None);
        assert_eq!(recorded, DUST);
    }

    /// Proven post-quantum credits, which the harness does not spend,
    /// keep the entry alone or beside `P2pkh` credits; the sweep gate
    /// judges the `P2pkh` credits alone.
    #[test]
    fn should_keep_the_entry_for_post_quantum_credits_alone_or_mixed() {
        const GATE: Credits = 100_000;
        const PQ: Credits = 500_000_000;
        assert_eq!(
            platform_disposition(0, PQ, GATE),
            PlatformDisposition {
                sweep: false,
                dust: 0,
                unrecovered: PQ,
            }
        );
        assert_eq!(
            platform_disposition(200_000_000, PQ, GATE),
            PlatformDisposition {
                sweep: true,
                dust: 0,
                unrecovered: PQ,
            }
        );
        assert_eq!(
            platform_disposition(1_000, 0, GATE),
            PlatformDisposition {
                sweep: false,
                dust: 1_000,
                unrecovered: 0,
            }
        );
        for (p2pkh, p2pqkh, kept) in [
            (0, PQ, true),
            (200_000_000, PQ, true),
            (200_000_000, 0, false),
        ] {
            let mut report = SweepReport::default();
            platform_disposition(p2pkh, p2pqkh, GATE).retain_unrecovered(&[7; 32], &mut report);
            assert_eq!(
                report.has_failures(),
                kept,
                "{p2pkh} P2pkh + {p2pqkh} P2pqkh"
            );
        }
    }

    /// Pin the "had_funds_to_recover vs broadcasts_succeeded"
    /// distinction. A wallet with funds whose every sweep step
    /// succeeded must report both flags; a wallet with funds whose
    /// every step failed must report `had_funds_to_recover=true`
    /// AND `has_failures()=true` AND `broadcasts_succeeded=0`. This
    /// is what `sweep_orphans` keys on to bucket
    /// `swept_with_broadcast` vs `failed_retained`.
    #[test]
    fn sweep_report_buckets_broadcasts_correctly() {
        let clean = SweepReport {
            had_funds_to_recover: true,
            broadcasts_succeeded: 2,
            ..Default::default()
        };
        assert!(!clean.has_failures());
        assert!(clean.had_funds_to_recover);

        let leaky = SweepReport {
            had_funds_to_recover: true,
            broadcast_failures: vec!["platform[X]: bar".into()],
            ..Default::default()
        };
        assert!(leaky.has_failures());
        assert_eq!(leaky.broadcasts_succeeded, 0);
        assert!(leaky.had_funds_to_recover);
    }

    /// Regression guard for #556/#559: a sweep/funding signer MUST NOT
    /// be the static `0..DIP17_GAP_LIMIT` window — a long-lived wallet
    /// whose pool drifted past index 20 has funded addresses the static
    /// signer holds no key for, so the sweep can't sign and funds bleed
    /// one-way (the bank drain). Fails if anyone reintroduces
    /// `make_platform_signer` (or any fixed-window signer) on a
    /// sweep/funding path. Non-funded, deterministic — no bank/network.
    #[test]
    fn static_gap_window_signer_cannot_sign_drifted_index() {
        let seed = [0x42u8; 64];
        let net = Network::Testnet;
        let drifted = DIP17_GAP_LIMIT + 5; // 25 — outside the static 0..20 window

        // The pkh the production DIP-17 derivation assigns to the
        // drifted index, taken from the same constructor the sweep now
        // uses (single-index signer → its only key is that pkh).
        let single = from_seed_for_platform_addresses(
            &seed,
            net,
            DEFAULT_ACCOUNT_INDEX_PUB,
            DEFAULT_KEY_CLASS_PUB,
            [drifted],
        )
        .expect("derive single drifted-index signer");
        let drifted_pkh: [u8; 20] = *single
            .address_private_keys
            .keys()
            .next()
            .expect("single-index signer has exactly one key");

        // The OLD static-window signer (the #556/#559 bug) has NO key
        // for the drifted index — this is precisely why the sweep
        // failed and funds bled.
        let static_signer = make_platform_signer(&seed, net).expect("build static-window signer");
        assert!(
            !static_signer
                .address_private_keys
                .contains_key(&drifted_pkh),
            "static 0..DIP17_GAP_LIMIT signer must NOT key a drifted (idx={drifted}) \
             address — if this passes, a fixed-window signer is back on a \
             sweep/funding path and the bank will bleed (#556/#559)"
        );

        // The pool signer the sweep now builds (idx 0..=drifted) DOES
        // key it — the S-1 fix recovers drifted-index funds.
        let pool_signer = from_seed_for_platform_addresses(
            &seed,
            net,
            DEFAULT_ACCOUNT_INDEX_PUB,
            DEFAULT_KEY_CLASS_PUB,
            0..=drifted,
        )
        .expect("build synced-pool signer");
        assert!(
            pool_signer.address_private_keys.contains_key(&drifted_pkh),
            "synced-pool signer (0..={drifted}) MUST key the drifted address — \
             the S-1 sweep fix depends on this"
        );
    }
}
