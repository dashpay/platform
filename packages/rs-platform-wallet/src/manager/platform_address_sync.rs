//! Periodic platform-address balance sync coordinator.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use arc_swap::{ArcSwap, ArcSwapOption};
use dash_sdk::platform::address_sync::{AddressSyncConfig, AddressSyncResult};
use dpp::identity::KeyType;
use key_wallet::PlatformP2PKHAddress;
use tokio::time::{sleep, Instant};

use crate::wallet::platform_addresses::p2pqkh::{P2pqkhDiscoveryEnds, P2pqkhDiscoveryPass};
use crate::wallet::{
    P2pqkhDiscovery, P2pqkhDiscoveryEnd, P2pqkhDiscoveryStop, P2pqkhSeedResolver,
    PlatformAddressTag, P2PQKH_DISCOVERY_PASS_LIMIT,
};

use dash_async::ThreadRegistry;

use crate::error::PlatformWalletError;
use crate::events::PlatformEventManager;
use crate::manager::sync_loop::{
    start_sync_loop, sync_controls, Admission, SyncCoordinator, SyncLoop,
};
use crate::manager::{QuiesceGuard, WalletWorker, COORDINATOR_DRAIN_BUDGET};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// Default cadence.
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 15;

/// Outcome of syncing a single wallet in a pass.
#[derive(Debug)]
pub enum WalletSyncOutcome {
    /// Combined sync result across every account on the wallet. The unified provider performs one
    /// trunk/branch scan and returns a single result per wallet.
    Ok(AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>),
    /// Error message from the failed sync.
    Err(String),
}

impl WalletSyncOutcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, WalletSyncOutcome::Ok(_))
    }
}

/// Summary of one full pass across every registered wallet.
#[derive(Debug, Default)]
pub struct PlatformAddressSyncSummary {
    /// Per-wallet outcomes keyed by `WalletId`.
    pub wallet_results: BTreeMap<WalletId, WalletSyncOutcome>,
    /// Unix seconds at which the pass completed. `0` means "no pass ran"
    /// (e.g. a concurrent pass was already in flight and we skipped).
    pub sync_unix_seconds: u64,
    /// The id of the pass: the manager numbers its passes from 1, in the
    /// order they are admitted, the loop's and `sync_now`'s alike, and never
    /// reuses a number, a reset of the sync state included. The completion
    /// event carries the same id, so a host that knows the id of a pass it
    /// started can tell that pass's events from those of a pass that began
    /// earlier and ends later. `0` means no pass ran, as for
    /// `sync_unix_seconds`.
    pub pass_id: u64,
}

impl PlatformAddressSyncSummary {
    pub fn is_empty(&self) -> bool {
        self.wallet_results.is_empty()
    }

    pub fn success_count(&self) -> usize {
        self.wallet_results.values().filter(|o| o.is_ok()).count()
    }

    pub fn error_count(&self) -> usize {
        self.wallet_results.len() - self.success_count()
    }
}

/// Periodic platform-address balance sync coordinator.
///
/// Holds a handle to the same `wallets` map owned by [`PlatformWalletManager`] (via `Arc`), so
/// wallets added after `start` are picked up on the next tick without any re-registration.
///
/// Each pass:
/// 1. Snapshots the wallet map (short read lock, no await while held).
/// 2. Calls [`PlatformAddressWallet::sync_balances`] on each wallet,
///    using the shared `config`.
/// 3. Stores the pass timestamp.
/// 4. Dispatches [`PlatformEventManager::on_platform_address_sync_completed`].
///
/// `sync_now` is re-entrant-safe: if a pass is already running, calling `sync_now` again returns an
/// empty summary immediately (the caller can check `is_syncing()` to distinguish).
pub struct PlatformAddressSyncManager {
    wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    event_manager: Arc<PlatformEventManager>,
    sync: SyncLoop,
    config: ArcSwapOption<AddressSyncConfig>,
    /// The id of the last pass admitted; `0` before the first. See
    /// [`PlatformAddressSyncSummary::pass_id`].
    last_pass_id: AtomicU64,
    /// The searches for `P2pqkh` addresses under way ([`Self::discover_p2pqkh_addresses`]).
    discoveries: DiscoveryGate,
}

/// The searches for `P2pqkh` addresses a manager has under way. A search reads a seed, derives
/// and stores addresses between its balance passes, where it holds no pass's turn, so a
/// shutdown that only waited for passes could end while a search still wrote through the
/// manager's store. This lets a shutdown refuse new searches, end the running ones and wait
/// for them.
#[derive(Default)]
struct DiscoveryGate {
    state: Mutex<DiscoveriesUnderWay>,
    /// Stopped once the manager shuts down.
    closed: P2pqkhDiscoveryStop,
}

#[derive(Default)]
struct DiscoveriesUnderWay {
    running: usize,
    sealed: bool,
}

/// One search under way; it is counted out when this is dropped.
struct RunningDiscovery<'a>(&'a DiscoveryGate);

impl Drop for RunningDiscovery<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.running = state.running.saturating_sub(1);
    }
}

impl DiscoveryGate {
    /// Counts a search in, or refuses it once the manager shuts down.
    fn enter(&self) -> Option<RunningDiscovery<'_>> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.sealed {
            return None;
        }
        state.running += 1;
        Some(RunningDiscovery(self))
    }

    /// Refuses every later search and ends the running ones before their next step.
    fn seal(&self) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .sealed = true;
        self.closed.stop();
    }

    fn running(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .running
    }

    /// Whether every search ended by `deadline`.
    async fn drained_by(&self, deadline: Instant) -> bool {
        while self.running() > 0 {
            if Instant::now() >= deadline {
                return false;
            }
            sleep(DISCOVERY_DRAIN_POLL).await;
        }
        true
    }
}

/// How often a shutdown looks whether the searches under way ended.
const DISCOVERY_DRAIN_POLL: Duration = Duration::from_millis(20);

impl PlatformAddressSyncManager {
    pub fn new(
        wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
        event_manager: Arc<PlatformEventManager>,
        registry: Arc<ThreadRegistry<WalletWorker>>,
    ) -> Self {
        Self {
            wallets,
            event_manager,
            sync: SyncLoop::new(
                WalletWorker::PlatformAddressSync,
                registry,
                DEFAULT_SYNC_INTERVAL_SECS,
            ),
            config: ArcSwapOption::empty(),
            last_pass_id: AtomicU64::new(0),
            discoveries: DiscoveryGate::default(),
        }
    }

    sync_controls!();

    /// Replace the shared [`AddressSyncConfig`] used on every pass.
    ///
    /// `None` means "use SDK defaults" (what the old iOS path did).
    pub fn set_config(&self, config: Option<AddressSyncConfig>) {
        self.config.store(config.map(Arc::new));
    }

    /// Snapshot the current config (cheap — an atomic pointer load).
    fn current_config(&self) -> Option<AddressSyncConfig> {
        self.config.load().as_ref().map(|arc| (**arc).clone())
    }

    /// Start the background sync loop. Idempotent — calling while
    /// already running is a no-op.
    pub fn start(self: Arc<Self>) {
        start_sync_loop(self, None, "platform-address");
    }

    /// Stop the background sync loop. No-op if not running.
    pub fn stop(&self) {
        self.sync.cancel_loop();
    }

    #[must_use = "None means the pass did NOT drain; the caller must fail closed"]
    pub(crate) async fn quiesce_held(&self) -> Option<QuiesceGuard<'_>> {
        self.quiesce_held_within(COORDINATOR_DRAIN_BUDGET).await
    }

    pub(crate) async fn quiesce_held_within(&self, budget: Duration) -> Option<QuiesceGuard<'_>> {
        self.sync.drain(|| self.stop(), budget).await
    }

    /// [`quiesce_within`](Self::quiesce_within) that **seals** the gate:
    /// admission never reopens on this coordinator instance.
    ///
    /// It also refuses every later search for `P2pqkh` addresses, ends the running ones and
    /// waits for them within the same budget: a search writes to the store between its passes.
    pub(crate) async fn quiesce_sealed_within(&self, budget: Duration) -> bool {
        let deadline = Instant::now() + budget;
        self.discoveries.seal();
        let passes_drained = self.sync.drain_sealed(|| self.stop(), budget).await;
        let discoveries_drained = self.discoveries.drained_by(deadline).await;
        passes_drained && discoveries_drained
    }

    /// Run one sync pass across every registered wallet.
    ///
    /// The summary carries the pass's id ([`PlatformAddressSyncSummary::pass_id`]),
    /// the one its completion event carries; a pass that did not run (another
    /// was in flight, or the coordinator is quiescing) has id `0`.
    pub async fn sync_now(&self) -> PlatformAddressSyncSummary {
        let Admission::Admitted(_permit) = self.sync.admit_sweep() else {
            return PlatformAddressSyncSummary::default();
        };
        // Numbered once admitted, so a pass that never ran takes no number.
        // The admission permit keeps passes from overlapping; the counter
        // only has to be unique and increasing.
        let pass_id = self.last_pass_id.fetch_add(1, Ordering::AcqRel) + 1;

        let snapshot = self.wallets.load_full();
        let config = self.current_config();

        let mut summary = PlatformAddressSyncSummary {
            pass_id,
            ..PlatformAddressSyncSummary::default()
        };
        for (&wallet_id, wallet) in snapshot.iter() {
            let outcome = match wallet.platform().sync_balances(config.clone()).await {
                Ok(result) => WalletSyncOutcome::Ok(result),
                Err(e) => {
                    tracing::warn!(
                        "Platform address sync failed for wallet {}: {}",
                        hex::encode(wallet_id),
                        e
                    );
                    WalletSyncOutcome::Err(e.to_string())
                }
            };
            // The resume loop looks at pending operations between passes.
            // While it is not running (it could not start on the runtime
            // the wallet was loaded on, or its thread did not start), a pass
            // looks, as it did before the loop.
            if !self.sync.worker_is_running(WalletWorker::PendingOperations) {
                wallet.settle_open_operations().await;
            }
            summary.wallet_results.insert(wallet_id, outcome);
        }

        let now = SyncLoop::unix_now();
        summary.sync_unix_seconds = now;
        self.sync.record_completed(now);

        self.event_manager
            .on_platform_address_sync_completed(&summary);

        summary
    }

    /// Sync a single wallet on demand.
    pub async fn sync_wallet(
        &self,
        wallet_id: &WalletId,
    ) -> Result<AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>, PlatformWalletError>
    {
        let _permit = match self.sync.admit() {
            Admission::Admitted(permit) => permit,
            Admission::Busy => {
                return Err(PlatformWalletError::AddressSync(
                    "a platform-address sync pass is already in flight; retry once it completes"
                        .to_string(),
                ));
            }
            Admission::Closed => {
                return Err(PlatformWalletError::AddressSync(
                    "platform-address sync is quiescing; retry once the reset / teardown completes"
                        .to_string(),
                ));
            }
        };

        let wallet = {
            let wallets = self.wallets.load();
            wallets.get(wallet_id).cloned()
        };
        let wallet =
            wallet.ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(wallet_id)))?;

        self.pass_over(&wallet).await
    }

    /// One balance pass over `wallet`, with the shared configuration. The caller holds the
    /// turn.
    async fn pass_over(
        &self,
        wallet: &PlatformWallet,
    ) -> Result<AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>, PlatformWalletError>
    {
        let config = self.current_config();
        let synced = wallet.platform().sync_balances(config).await;
        // As after a pass of the loop, which may not be running.
        wallet.settle_open_operations().await;
        synced
    }

    /// Finds every `P2pqkh` address of the wallet that holds or held credits, in one call:
    /// derives the addresses of `key_type` the wallet lacks, runs a balance pass over the
    /// wallet, and does both again until a pass finds no further address used. What the wallet
    /// lacks is what [`PlatformAddressWallet::p2pqkh_addresses_to_derive`] counts: in each
    /// platform payment account, every address up to the gap limit past the highest used one.
    ///
    /// The search covers every key type an address may use, not only `key_type`: another app with
    /// the same recovery phrase may have received at one of the others. It completes each one
    /// the wallet already uses. Of each one the wallet holds no address of it derives the first
    /// addresses, up to the gap limit, and has the next pass look at them. One of them used: the
    /// wallet takes the key type up in that account, as it does `key_type`. None used: it keeps
    /// the first address alone, which later passes watch, so it looks once and still notices
    /// when the key type comes into use.
    ///
    /// For a host to call once when a wallet is restored and each time it is unlocked. The
    /// wallet keeps no seed and these addresses derive from the seed alone, so a balance pass
    /// can mark an address used and cannot derive the ones past it. A wallet restored with more
    /// used addresses than the gap limit would show a part of its credits until it was handed
    /// its seed again, once for every further stretch. A host must not make up for that with a
    /// loop of its own over [`PlatformAddressWallet::derive_p2pqkh_addresses`] and a sync.
    ///
    /// `seed` is asked for the wallet's seed at most once, when the search first has an address
    /// to derive, and not at all when the wallet lacks none and has looked at the other key
    /// types before: a search of a wallet that is complete reads no keychain. The search keeps the seed until it ends, across its passes,
    /// and wipes it then.
    ///
    /// Each pass is one of the manager's: it takes the turn the background loop's passes and
    /// [`Self::sync_wallet`] take, runs with the shared configuration, and covers the wallet's
    /// `P2pkh` addresses too. A wallet whose states a pass of this session already made current
    /// gets no pass, so a search that follows a sync and has nothing to derive asks the network
    /// nothing. While another pass has the turn the search waits, and takes what that pass
    /// found.
    ///
    /// The result says how the search ended, and only [`P2pqkhDiscoveryEnd::Complete`] says
    /// that nothing is missing. One search runs for a wallet at a time; a second waits for the
    /// first. `stop` ends it early, between two of its steps: the host makes the
    /// [`P2pqkhDiscoveryStop`] before it calls this, so a stop at any time after that is seen. A
    /// reset of the wallet's platform address sync state ends it too, as
    /// [`P2pqkhDiscoveryEnd::SyncClosed`]: the reset waits for the search to end and no search
    /// runs while it clears, so a search started before the reset returned writes nothing after
    /// it. So does a
    /// shutdown of the manager, which waits for the search to end: a manager that shuts down
    /// starts none, and reads no seed for it.
    ///
    /// On a network that does not have the address type yet the addresses the wallet lacks are
    /// derived, no pass runs, and the search ends as
    /// [`P2pqkhDiscoveryEnd::NetworkWithoutAddressType`].
    ///
    /// # Errors
    ///
    /// After every error the wallet keeps, and has stored, the addresses derived and the
    /// balances found before it. The same call continues from there.
    ///
    /// - [`PlatformWalletError::WalletNotFound`] when no wallet is registered under
    ///   `wallet_id`, or it was removed while the search ran.
    /// - [`PlatformWalletError::P2pqkhAddressStorageUnsupported`],
    ///   [`PlatformWalletError::KeyDerivation`] for a key type no such address may use, and
    ///   [`PlatformWalletError::AccountNotFound`], as
    ///   [`PlatformAddressWallet::p2pqkh_addresses_to_derive`] returns them. The seed is not
    ///   asked for.
    /// - The error of `seed` when it could not produce the seed.
    /// - [`PlatformWalletError::SeedMismatch`], [`PlatformWalletError::PersisterStore`] and the
    ///   other errors of [`PlatformAddressWallet::derive_p2pqkh_addresses`].
    /// - The error of a balance pass that failed ([`PlatformAddressWallet::sync_balances`]),
    ///   and the SDK's error when the network's protocol version could not be asked.
    /// - [`PlatformWalletError::AddressSync`] when other passes kept the search waiting for
    ///   two minutes, for their turn or for the wallet, and it found nothing new meanwhile.
    ///   The limit is on the waits before a pass is asked for. A pass the search asked for
    ///   runs to its end, behind one a caller of
    ///   [`PlatformAddressWallet::sync_balances`] began first if there is one.
    /// - [`PlatformWalletError::Persistence`] when every address was found and the store did
    ///   not take what a pass found for some of them. The wallet holds it until it restarts,
    ///   and the next balance pass stores it. Also when the store did not take the addresses
    ///   of another key type: the wallet does not hold those, and the next pass looks again.
    ///
    /// [`PlatformAddressWallet::p2pqkh_addresses_to_derive`]: crate::wallet::PlatformAddressWallet::p2pqkh_addresses_to_derive
    /// [`PlatformAddressWallet::derive_p2pqkh_addresses`]: crate::wallet::PlatformAddressWallet::derive_p2pqkh_addresses
    /// [`P2pqkhDiscoveryEnd::SyncClosed`]: crate::wallet::P2pqkhDiscoveryEnd::SyncClosed
    /// [`PlatformAddressWallet::sync_balances`]: crate::wallet::PlatformAddressWallet::sync_balances
    /// [`P2pqkhDiscoveryEnd::Complete`]: crate::wallet::P2pqkhDiscoveryEnd::Complete
    /// [`P2pqkhDiscoveryEnd::NetworkWithoutAddressType`]: crate::wallet::P2pqkhDiscoveryEnd::NetworkWithoutAddressType
    pub async fn discover_p2pqkh_addresses(
        &self,
        wallet_id: &WalletId,
        key_type: KeyType,
        seed: P2pqkhSeedResolver<'_>,
        stop: &P2pqkhDiscoveryStop,
    ) -> Result<P2pqkhDiscovery, PlatformWalletError> {
        // Before the wallet is looked up, the seed read or anything stored: a manager that
        // shuts down takes no search, and waits for the ones it took.
        let Some(_under_way) = self.discoveries.enter() else {
            return Ok(P2pqkhDiscovery {
                end: P2pqkhDiscoveryEnd::SyncClosed,
                derived: 0,
                passes: 0,
            });
        };
        let wallet = {
            let wallets = self.wallets.load();
            wallets.get(wallet_id).cloned()
        };
        let wallet =
            wallet.ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(wallet_id)))?;
        let pass = async || {
            let _turn = match self.sync.admit() {
                Admission::Admitted(turn) => turn,
                Admission::Busy => return Ok(P2pqkhDiscoveryPass::Busy),
                Admission::Closed => return Ok(P2pqkhDiscoveryPass::Closed),
            };
            self.pass_over(&wallet).await?;
            Ok(P2pqkhDiscoveryPass::Ran)
        };
        let ends = P2pqkhDiscoveryEnds {
            stop,
            closed: &self.discoveries.closed,
        };
        wallet
            .platform()
            .discover_p2pqkh_addresses_with(key_type, seed, ends, P2PQKH_DISCOVERY_PASS_LIMIT, pass)
            .await
    }
}

impl SyncCoordinator for PlatformAddressSyncManager {
    fn sync_loop(&self) -> &SyncLoop {
        &self.sync
    }

    async fn background_pass(&self) {
        self.sync_now().await;
    }
}

impl std::fmt::Debug for PlatformAddressSyncManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformAddressSyncManager")
            .field("is_running", &self.is_running())
            .field("is_syncing", &self.is_syncing())
            .field("interval_secs", &self.interval().as_secs())
            .field("last_sync_unix", &self.last_sync_unix_seconds())
            .finish()
    }
}

#[cfg(test)]
mod tests;
