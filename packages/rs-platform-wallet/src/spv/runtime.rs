//! SPV client runtime — manages the DashSpvClient lifecycle.

use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures::executor::block_on;
use tokio::sync::{Notify, RwLock};
use tokio::task::{JoinError, JoinHandle};

use dashcore::blockdata::transaction::special_transaction::coinbase::CoinbasePayload;
use dashcore::sml::llmq_entry_verification::LLMQEntryVerificationStatus;
use dashcore::sml::llmq_type::LLMQType;
use dashcore::sml::masternode_list::MasternodeList;
use dashcore::sml::masternode_list_entry::MasternodeListEntry;
use dashcore::{PubkeyHash, QuorumHash, Transaction};

use dash_spv::network::PeerNetworkManager;
use dash_spv::{
    BroadcastResult, ClientConfig, DashSpvClient, EventHandler, SyncProgress, SyncState,
};

use key_wallet_manager::WalletManager;

use crate::broadcaster::BroadcastError;
use crate::error::PlatformWalletError;
use crate::events::PlatformEventManager;
use crate::masternode::list::{CurrentMasternodeList, MasternodeListSummary};
use crate::spv::peers::{classify_peers, PeerTracker, SpvPeerInfo};
use crate::wallet::asset_lock::sync::locate::HeaderLookup;
use crate::wallet::platform_wallet::PlatformWalletInfo;

type SpvClient = DashSpvClient<WalletManager<PlatformWalletInfo>, PeerNetworkManager>;

fn quorum_lookup_key(display_order: [u8; 32]) -> QuorumHash {
    let mut internal_order = display_order;
    internal_order.reverse();
    QuorumHash::from_byte_array(internal_order)
}

const MASTERNODE_LIST_TIP_LAG: u32 = 2;

fn is_synced_to_tip(progress: &SyncProgress) -> bool {
    progress
        .headers()
        .is_ok_and(|headers| headers.state() == SyncState::Synced)
        && progress.masternodes().is_ok_and(|masternodes| {
            masternodes.state() == SyncState::Synced
                && masternodes
                    .current_height()
                    .saturating_add(MASTERNODE_LIST_TIP_LAG)
                    >= masternodes.block_header_tip_height()
        })
}

/// A quorum public key from the SPV masternode state, see
/// [`SpvRuntime::get_quorum_public_key_with_status`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpvQuorumPublicKey {
    /// The quorum's BLS public key.
    pub public_key: [u8; 48],
    /// dash-spv's verification status for the quorum. Never `Invalid`: the lookup skips invalid
    /// entries. Only `Verified` makes the key fit to verify Platform proofs.
    pub status: LLMQEntryVerificationStatus,
}

const SPV_STOP_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Default)]
enum Shutdown {
    #[default]
    Idle,
    Running(JoinHandle<Result<(), JoinError>>),
    Failed(String),
}

/// SPV client runtime — owns the `DashSpvClient` and drives sync.
///
/// Events are dispatched through [`PlatformEventManager`] to all registered
/// handlers by reference (no cloning).
///
/// # Lifecycle
///
/// [`start`](Self::start) works only on a stopped runtime. [`stop`](Self::stop)
/// is idempotent; once it returns `Ok`, no SPV task runs and the storage
/// directory is released. A stop that does not complete says which way:
/// - [`ShutdownIncomplete`](PlatformWalletError::ShutdownIncomplete): teardown
///   outlived the wait and continues. Stop again; start and storage clear
///   return the same error until a stop completes.
/// - [`SpvProcessRestartRequired`](PlatformWalletError::SpvProcessRestartRequired):
///   startup or teardown panicked. This runtime refuses every later start,
///   stop and storage clear, and nothing is promised about SPV in this
///   process until it restarts.
pub struct SpvRuntime {
    event_manager: Arc<PlatformEventManager>,
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    client: RwLock<Option<SpvClient>>,
    last_config: RwLock<Option<ClientConfig>>,
    task: Mutex<Option<JoinHandle<()>>>,
    shutdown: tokio::sync::Mutex<Shutdown>,
    owner_released: AtomicBool,
    peer_tracker: Arc<PeerTracker>,
    run_sessions: AtomicU64,
    readiness_changed: Arc<Notify>,
}

fn classify_spv_send_error(error: dash_spv::error::SpvError) -> BroadcastError {
    use dash_spv::error::{NetworkError, SpvError};

    match error {
        SpvError::Network(NetworkError::NotConnected) => BroadcastError::Rejected {
            reason: "SPV broadcast not sent: no connected peers".to_string(),
        },
        other => BroadcastError::MaybeSent {
            reason: format!("SPV acceptance check failed: {other}"),
        },
    }
}

// TODO: We want it better
impl SpvRuntime {
    /// Create a new SPV runtime.
    pub fn new(
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        event_manager: Arc<PlatformEventManager>,
    ) -> Self {
        let readiness_changed = Arc::new(Notify::new());
        Self {
            event_manager,
            wallet_manager,
            client: RwLock::new(None),
            last_config: RwLock::new(None),
            task: Mutex::new(None),
            shutdown: tokio::sync::Mutex::new(Shutdown::Idle),
            owner_released: AtomicBool::new(false),
            peer_tracker: Arc::new(PeerTracker::new(Arc::clone(&readiness_changed))),
            run_sessions: AtomicU64::new(0),
            readiness_changed,
        }
    }

    /// Start SPV sync.
    ///
    /// Fails with [`PlatformWalletError::InvalidParameter`] for a `config`
    /// whose network is not the wallet manager's.
    pub async fn start(&self, config: ClientConfig) -> Result<(), PlatformWalletError> {
        self.ensure_startable(&config).await?;
        let shutdown = self.shutdown.lock().await;
        self.start_locked(config, &shutdown).await
    }

    /// The checks a start runs before it queues for the `shutdown` lock: not
    /// already running, nothing left unjoined by an earlier start or stop
    /// (fail fast instead of queueing behind a stop that is still joining),
    /// and a `config` for the wallet manager's network.
    ///
    /// The wallet manager's network is its SDK's, which the manager's SPV
    /// quorum source serves keys for. A client of another network would sync
    /// that chain, and its quorums would vouch for the SDK's proofs. Checked
    /// last, so a start on a running client is refused before it could wait
    /// for the wallet manager behind that client's sync.
    async fn ensure_startable(&self, config: &ClientConfig) -> Result<(), PlatformWalletError> {
        if self.client.read().await.is_some() {
            return Err(PlatformWalletError::SpvAlreadyRunning);
        }
        self.ensure_no_live_run_loop()?;
        if config.restrict_to_configured_peers
            && !config.peers.is_empty()
            && config.peers.iter().all(|peer| peer.port() == 0)
        {
            return Err(PlatformWalletError::InvalidParameter(
                "restrict_to_configured_peers is set, but every configured peer has port 0, \
                 so the SPV client could reach none of them"
                    .to_string(),
            ));
        }
        let network = self.wallet_manager.read().await.network();
        if config.network != network {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "the SPV client is configured for {:?}, but the wallet manager is on {:?}",
                config.network, network
            )));
        }
        Ok(())
    }

    /// Start SPV sync and publish its run loop as one operation under the
    /// shutdown lock.
    ///
    /// The owner is checked twice. First right after the lock is taken, before the store is opened:
    /// an owner whose teardown ran ahead of this start ([`release_owner`](Self::release_owner),
    /// then a stop that found no client) must not have the store opened and its lock file held for
    /// seconds on its behalf — a manager created on the same directory meanwhile would find it
    /// locked. Then `publish` runs between construction and publication, still under the lock, and
    /// says whether the caller still owns the client — typically `!owner_released()`. It must not
    /// take a lock that another caller may hold while waiting for `shutdown` (a stop issued through
    /// a handle registry holds that registry's read guard while it waits): with a writer queued on
    /// such a lock, the check would wait on the writer, the writer on the stop's guard, and the
    /// stop on this `shutdown`. `false` means the owner went away during the start: the client just
    /// built is stopped under the same lock and `Ok(false)` is returned, so no run loop ever runs
    /// for an unowned client. A stop that does not complete is logged, not returned: the caller has
    /// no owner left to retry it through.
    pub async fn start_and_spawn<F>(
        self: &Arc<Self>,
        config: ClientConfig,
        publish: F,
    ) -> Result<bool, PlatformWalletError>
    where
        F: FnOnce() -> bool + Send,
    {
        self.ensure_startable(&config).await?;
        let mut shutdown = self.shutdown.lock().await;
        if self.owner_released() {
            return Ok(false);
        }
        self.start_locked(config, &shutdown).await?;

        if !publish() {
            if let Err(error) = self
                .stop_locked(&mut shutdown, |client| async move { client.stop().await })
                .await
            {
                tracing::warn!(
                    %error,
                    "orphaned SPV client stop failed: its owner was destroyed during the start"
                );
            }
            return Ok(false);
        }

        self.spawn_run_loop_locked();
        Ok(true)
    }

    /// Record that the object owning this runtime is going away, before its teardown stops SPV. A
    /// start whose owner check (`publish` in [`start_and_spawn`](Self::start_and_spawn)) runs after
    /// this never publishes a run loop: with the owner gone, nothing could stop it.
    pub fn release_owner(&self) {
        self.owner_released.store(true, Ordering::SeqCst);
    }

    /// Whether [`release_owner`](Self::release_owner) has been called.
    pub fn owner_released(&self) -> bool {
        self.owner_released.load(Ordering::SeqCst)
    }

    /// The construction half of [`start`](Self::start): the caller holds the
    /// `shutdown` lock, which is what keeps a concurrent stop out until the
    /// client is in place.
    async fn start_locked(
        &self,
        config: ClientConfig,
        shutdown: &Shutdown,
    ) -> Result<(), PlatformWalletError> {
        {
            let running = self.client.read().await;
            if running.is_some() {
                return Err(PlatformWalletError::SpvAlreadyRunning);
            }
        }
        self.ensure_joined(shutdown)?;

        let network_manager = PeerNetworkManager::new(&config).await;

        let event_handlers: Vec<Arc<dyn EventHandler>> = vec![
            Arc::clone(&self.event_manager) as Arc<dyn EventHandler>,
            Arc::clone(&self.peer_tracker) as Arc<dyn EventHandler>,
        ];

        let retained_config = config.clone();

        // TODO(dashpay/rust-dashcore#1103): dash-spv follows a fork as soon as a
        // peer sends a header whose parent is a stored block below the tip, and
        // rewinds its storage and the wallets to that block before the competing
        // branch is checked against the expected difficulty or chain work. Only
        // the best ChainLock bounds the rewind. Pin the upstream fix when it
        // lands: https://github.com/dashpay/rust-dashcore/issues/1103
        let spv_client = DashSpvClient::new(
            config,
            network_manager,
            Arc::clone(&self.wallet_manager),
            event_handlers,
        )
        .await
        .map_err(|e| PlatformWalletError::SpvError(e.to_string()))?;

        let mut client = self.client.write().await;
        *client = Some(spv_client);
        *self.last_config.write().await = Some(retained_config);
        self.run_sessions.fetch_add(1, Ordering::Relaxed);
        drop(client);
        self.readiness_changed.notify_waiters();

        Ok(())
    }

    /// Identifies the current run of the client: it changes on every successful
    /// [`start`](Self::start), so two reads that return the same value saw no stop and restart
    /// between them, however quickly a host cycled the client. 0 before the first start.
    pub fn run_session(&self) -> u64 {
        self.run_sessions.load(Ordering::Relaxed)
    }

    /// Refuse restart until all previous startup and shutdown work is joined.
    fn ensure_no_live_run_loop(&self) -> Result<(), PlatformWalletError> {
        let shutdown = self.shutdown.try_lock().map_err(|_| {
            PlatformWalletError::SpvError(
                "an SPV start or stop is still in progress; wait for it before starting SPV"
                    .to_string(),
            )
        })?;
        self.ensure_joined(&shutdown)
    }

    /// Check that nothing is left to join. Takes the locked `shutdown` state:
    /// `task` only changes under that lock, so the answer cannot go stale.
    fn ensure_joined(&self, shutdown: &Shutdown) -> Result<(), PlatformWalletError> {
        match shutdown {
            Shutdown::Idle => {}
            Shutdown::Running(_) => {
                return Err(PlatformWalletError::ShutdownIncomplete(
                    "SPV teardown is still running; stop SPV again before starting it".to_string(),
                ))
            }
            Shutdown::Failed(error) => {
                return Err(PlatformWalletError::SpvProcessRestartRequired(
                    error.clone(),
                ))
            }
        }
        let task = self.task_slot();
        if task.is_some() {
            return Err(PlatformWalletError::ShutdownIncomplete(
                "SPV startup has not been joined; stop SPV before restarting it".to_string(),
            ));
        }
        Ok(())
    }

    fn task_slot(&self) -> MutexGuard<'_, Option<JoinHandle<()>>> {
        self.task.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Check whether the SPV client has been started.
    pub fn is_started(&self) -> bool {
        self.client.try_read().map(|c| c.is_some()).unwrap_or(false)
    }

    /// Whether sync is running and dash-spv's current progress reports both
    /// header and masternode-list synchronization complete, with the newest
    /// masternode list at the header tip or just behind it.
    pub async fn is_ready(&self) -> bool {
        if !self.is_running() {
            return false;
        }
        self.sync_progress()
            .await
            .is_some_and(|progress| is_synced_to_tip(&progress))
    }

    /// Whether SPV sync is running or starting. `false` once background sync has failed, although
    /// the client stays started until [`Self::stop`]. Never waits, so an event handler may call it.
    pub fn is_running(&self) -> bool {
        let Ok(client) = self.client.try_read() else {
            return false;
        };
        let Some(client) = client.as_ref() else {
            return false;
        };
        let starting = self
            .task_slot()
            .as_ref()
            .is_some_and(|task| !task.is_finished());
        starting || client.is_running()
    }

    async fn is_broadcast_ready(&self) -> bool {
        self.client.read().await.is_some() && !self.peer_tracker.snapshot().is_empty()
    }

    /// Resolve once a broadcast could actually reach the network, or when
    /// `timeout` elapses. Returns whether readiness was reached.
    ///
    /// Readiness is pushed, not polled: the wait re-checks only when `start` stores a client or a
    /// `PeersUpdated` snapshot lands. While neither happens it stays parked — including the "peers
    /// listed but client gone" window `stop` leaves until it clears the tracker. It registers for
    /// the wake-up before each check, so a transition racing the check is never missed.
    /// Cancel-safe: dropping it drops only the registration.
    ///
    /// The bound is a plain `Duration` and is applied with [`tokio::time::timeout`], which
    /// saturates an unrepresentable deadline instead of panicking the way `Instant::now() +
    /// timeout` does. That matters because callers reach here through `extern "C"` entry points
    /// whose timeout arrives as an unrestricted `u64`, and a panic in an FFI frame aborts the host
    /// process.
    pub async fn wait_until_ready(&self, timeout: Duration) -> bool {
        tokio::time::timeout(timeout, async {
            loop {
                let mut changed = pin!(self.readiness_changed.notified());
                changed.as_mut().enable();
                if self.is_broadcast_ready().await {
                    return;
                }
                changed.await;
            }
        })
        .await
        .is_ok()
    }

    pub(crate) async fn broadcast_transaction_and_wait(
        &self,
        tx: &Transaction,
        timeout: Option<Duration>,
    ) -> Result<BroadcastResult, BroadcastError> {
        let client_guard = self.client.read().await;
        let client = client_guard.as_ref().ok_or(BroadcastError::Rejected {
            reason: "SPV broadcast not sent: client not started".to_string(),
        })?;

        client
            .broadcast_transaction_and_wait(tx, timeout)
            .await
            .map_err(classify_spv_send_error)
    }

    /// Look up the public key of a quorum dash-spv verified, for Platform
    /// proof verification.
    pub async fn get_quorum_public_key(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        height: u32,
    ) -> Result<[u8; 48], PlatformWalletError> {
        let quorum = self
            .get_quorum_public_key_with_status(quorum_type, quorum_hash, height)
            .await?;
        match quorum.status {
            LLMQEntryVerificationStatus::Verified => Ok(quorum.public_key),
            LLMQEntryVerificationStatus::Invalid(error) => {
                Err(PlatformWalletError::SpvError(format!(
                    "quorum {quorum_type}:{} is invalid: {error}",
                    hex::encode(quorum_hash)
                )))
            }
            status => Err(PlatformWalletError::QuorumNotVerified {
                quorum_type,
                quorum_hash,
                status,
            }),
        }
    }

    /// Look up a quorum public key via the SPV masternode state, with
    /// dash-spv's verification status for the quorum.
    ///
    /// Only [`LLMQEntryVerificationStatus::Verified`] means dash-spv checked the quorum's
    /// commitment against the members it derives for the quorum. Any other status is a key dash-spv
    /// holds but has not verified, which must not verify Platform proofs;
    /// [`Self::get_quorum_public_key`] enforces that.
    pub async fn get_quorum_public_key_with_status(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        height: u32,
    ) -> Result<SpvQuorumPublicKey, PlatformWalletError> {
        let llmq_type = match u8::try_from(quorum_type).map(LLMQType::from) {
            Ok(LLMQType::LlmqtypeUnknown(_)) | Err(_) => {
                return Err(PlatformWalletError::InvalidParameter(format!(
                    "quorum type {quorum_type} is not an LLMQ type"
                )));
            }
            Ok(llmq_type) => llmq_type,
        };

        let client_guard = self.client.read().await;
        let client = client_guard.as_ref().ok_or(PlatformWalletError::SpvError(
            "SPV Client not started".to_string(),
        ))?;

        let qh = quorum_lookup_key(quorum_hash);

        let quorum = client
            .get_quorum_at_height(height, llmq_type, qh)
            .await
            .map_err(|e| PlatformWalletError::SpvError(e.to_string()))?;

        Ok(SpvQuorumPublicKey {
            public_key: *quorum.quorum_entry.quorum_public_key.as_ref(),
            status: quorum.verified,
        })
    }

    /// Start upstream's background sync while retaining its client for queries and stop.
    async fn run(&self) -> Result<(), PlatformWalletError> {
        let client_guard = self.client.read().await;
        let client = client_guard
            .as_ref()
            .ok_or(PlatformWalletError::SpvError(
                "SPV Client not started".to_string(),
            ))?
            .clone();
        drop(client_guard);

        let result = client
            .run()
            .await
            .map_err(|e| PlatformWalletError::SpvError(e.to_string()));

        self.finish_startup(result).await
    }

    async fn finish_startup(
        &self,
        result: Result<(), PlatformWalletError>,
    ) -> Result<(), PlatformWalletError> {
        if result.is_err() {
            let client = self.client.write().await.take();
            if let Some(client) = client {
                client.stop().await;
            }
            self.peer_tracker.clear();
        }
        result
    }

    /// Stop SPV sync, waiting up to 15 seconds for startup and teardown.
    ///
    /// A timeout or cancelled caller leaves teardown tracked for the next stop.
    /// Restart stays blocked until a stop confirms completion. Client queries
    /// already in flight finish before teardown starts; this wait is unbounded.
    ///
    /// # Errors
    ///
    /// See the lifecycle on [`SpvRuntime`].
    pub async fn stop(&self) -> Result<(), PlatformWalletError> {
        self.stop_with(|client| async move { client.stop().await })
            .await
    }

    async fn stop_with<F, Fut>(&self, stop_client: F) -> Result<(), PlatformWalletError>
    where
        F: FnOnce(SpvClient) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let mut shutdown = self.shutdown.lock().await;
        self.stop_locked(&mut shutdown, stop_client).await
    }

    /// Run or rejoin teardown. The caller holds the `shutdown` lock.
    async fn stop_locked<F, Fut>(
        &self,
        shutdown: &mut Shutdown,
        stop_client: F,
    ) -> Result<(), PlatformWalletError>
    where
        F: FnOnce(SpvClient) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        if matches!(*shutdown, Shutdown::Idle) {
            let client = self.client.write().await.take();
            let startup = self.task_slot().take();
            let peers = Arc::clone(&self.peer_tracker);
            *shutdown = Shutdown::Running(tokio::spawn(async move {
                let result = match startup {
                    Some(task) => task.await,
                    None => Ok(()),
                };
                if let Some(client) = client {
                    stop_client(client).await;
                }
                peers.clear();
                result
            }));
        }

        if let Shutdown::Running(task) = shutdown {
            match tokio::time::timeout(SPV_STOP_TIMEOUT, task).await {
                Ok(Ok(Ok(()))) => *shutdown = Shutdown::Idle,
                Ok(result) => {
                    *shutdown = Shutdown::Failed(format!("SPV teardown task failed: {result:?}"))
                }
                Err(_) => {
                    return Err(PlatformWalletError::ShutdownIncomplete(
                        "SPV teardown timed out; it is still tracked for a retry".to_string(),
                    ))
                }
            }
        }
        match shutdown {
            Shutdown::Failed(error) => Err(PlatformWalletError::SpvProcessRestartRequired(
                error.clone(),
            )),
            _ => Ok(()),
        }
    }

    /// Start upstream background sync on the current Tokio runtime.
    ///
    /// Skipped with a warning while a start or stop is in progress, or while earlier startup or
    /// teardown is still unjoined. Call [`Self::stop`] to stop it.
    pub fn spawn_run_loop(self: &Arc<Self>) {
        let Ok(shutdown) = self.shutdown.try_lock() else {
            tracing::warn!("SPV background sync not spawned: an SPV start or stop is in progress");
            return;
        };
        if let Err(error) = self.ensure_joined(&shutdown) {
            tracing::warn!(%error, "SPV background sync not spawned: earlier SPV work is unjoined");
            return;
        }
        self.spawn_run_loop_locked();
    }

    fn spawn_run_loop_locked(self: &Arc<Self>) {
        let this = Arc::clone(self);
        let mut task = self.task_slot();
        *task = Some(tokio::spawn(async move {
            if let Err(e) = this.run().await {
                tracing::warn!("SpvRuntime background startup failed: {}", e);
            }
        }));
    }

    /// The peers the SPV client is currently connected to, each classified
    /// against the masternode list (Evonode / Masternode / Normal, or
    /// Unknown while the masternode list hasn't synced yet).
    pub async fn connected_peers(&self) -> Vec<SpvPeerInfo> {
        let client_guard = self.client.read().await;
        let Some(client) = client_guard.as_ref() else {
            return Vec::new();
        };

        let addresses = self.peer_tracker.snapshot();
        if addresses.is_empty() {
            return Vec::new();
        }

        let list = client.latest_masternode_list().await;
        drop(client_guard);
        classify_peers(&addresses, list.as_ref())
    }

    /// Snapshot of the current deterministic masternode list (DML) keyed by proTxHash in
    /// internal/wire byte order (matching a registration txid), mapping to each entry's `is_valid`
    /// flag — the authoritative input for masternode status (Active / Inactive / Retired).
    ///
    /// Returns `None` when the DML isn't available (the SPV client isn't running, its
    /// masternode-list engine isn't initialized, or the list hasn't synced yet), so the caller
    /// renders "Unknown" and keeps any previously persisted status. Blocking: acquires the client +
    /// engine `tokio::RwLock`s via `blocking_read`, so it must run off the async runtime (FFI
    /// blocking thread), mirroring the other `*_blocking` accessors.
    pub fn masternode_validity_snapshot_blocking(
        &self,
    ) -> Option<std::collections::HashMap<[u8; 32], bool>> {
        let list = {
            let client_guard = self.client.blocking_read();
            client_guard.as_ref()?.latest_masternode_list_blocking()?
        };

        let mut map = std::collections::HashMap::with_capacity(list.masternodes.len());
        for qualified in list.masternodes.values() {
            let entry = &qualified.masternode_list_entry;
            let mut pro_tx = [0u8; 32];
            pro_tx.copy_from_slice(entry.pro_reg_tx_hash.as_ref());
            map.insert(pro_tx, entry.is_valid);
        }
        Some(map)
    }

    /// The proTxHashes of every masternode in the current-tip deterministic masternode list whose
    /// voting key hash matches `voting_key_id` (the 20-byte hash160 of a voting public key).
    ///
    /// Each proTxHash is returned in internal byte order — the same `pro_reg_tx_hash.as_ref()`
    /// convention as [`Self::masternode_validity_snapshot_blocking`]. Returns an empty vec when the
    /// DML isn't available (SPV client not running, engine not initialized, or the masternode list
    /// hasn't synced yet). Blocking: acquires the client + engine `tokio::RwLock`s via
    /// `blocking_read`, so it must run off the async runtime (FFI blocking thread), mirroring the
    /// other `*_blocking` accessors.
    pub fn masternodes_by_voting_key_blocking(&self, voting_key_id: &PubkeyHash) -> Vec<[u8; 32]> {
        let list = {
            let client_guard = self.client.blocking_read();
            let Some(client) = client_guard.as_ref() else {
                return Vec::new();
            };
            let Some(list) = client.latest_masternode_list_blocking() else {
                return Vec::new();
            };
            list
        };

        masternodes_by_voting_key(&list, voting_key_id)
    }

    /// Snapshot of the current-tip deterministic masternode list as typed
    /// summaries.
    pub async fn masternode_list_summaries(&self) -> Option<Vec<MasternodeListSummary>> {
        let list = {
            let client_guard = self.client.read().await;
            client_guard.as_ref()?.latest_masternode_list().await?
        };
        Some(MasternodeListSummary::all_from_list(&list))
    }

    pub(crate) async fn masternode_list_entries(&self) -> Option<Vec<MasternodeListEntry>> {
        let list = {
            let client_guard = self.client.read().await;
            client_guard.as_ref()?.latest_masternode_list().await?
        };
        Some(
            list.masternodes
                .values()
                .map(|qualified| qualified.masternode_list_entry.clone())
                .collect(),
        )
    }

    /// [`Self::masternode_list_summaries`], but only while the list follows
    /// the chain ([`Self::is_ready`]). The plain read also returns a list
    /// restored from disk while sync is still catching up, and a transaction
    /// that restates an entry's fields must not copy them from such a list.
    pub(crate) async fn current_masternode_list_summaries(
        &self,
    ) -> Option<Vec<MasternodeListSummary>> {
        self.current_masternode_list()
            .await
            .ok()
            .map(|list| list.summaries)
    }

    pub(crate) fn current_masternode_list_summaries_blocking(
        &self,
    ) -> Result<Vec<MasternodeListSummary>, PlatformWalletError> {
        block_on(self.current_masternode_list()).map(|list| list.summaries)
    }

    /// The masternode list with its height, only while it follows the chain
    /// ([`Self::is_ready`]). Fails with
    /// [`PlatformWalletError::MasternodeListUnavailable`] otherwise, or when
    /// SPV restarted during the read.
    ///
    /// Readiness is checked when the call starts. If the tip moves on while
    /// the read is pending, the list returned can already lag behind it; the
    /// returned height shows by how much.
    pub async fn current_masternode_list(
        &self,
    ) -> Result<CurrentMasternodeList, PlatformWalletError> {
        // TODO: read the list from dash-spv once it returns it only while following the chain (rust-dashcore follow-up).
        self.while_following_the_chain(async {
            let list = {
                let client_guard = self.client.read().await;
                client_guard.as_ref()?.latest_masternode_list().await?
            };
            Some(CurrentMasternodeList::from_list(&list))
        })
        .await
        .ok_or(PlatformWalletError::MasternodeListUnavailable)
    }

    pub(crate) async fn current_masternode_list_entries(&self) -> Option<Vec<MasternodeListEntry>> {
        self.while_following_the_chain(self.masternode_list_entries())
            .await
    }

    async fn while_following_the_chain<T>(
        &self,
        read: impl Future<Output = Option<T>>,
    ) -> Option<T> {
        let session = self.run_session();
        if !self.is_ready().await {
            return None;
        }
        let value = read.await?;
        (self.run_session() == session).then_some(value)
    }

    pub(crate) async fn latest_coinbase(&self) -> Option<CoinbasePayload> {
        let client_guard = self.client.read().await;
        client_guard.as_ref()?.latest_coinbase().await
    }

    /// Blocking twin of [`Self::masternode_list_summaries`] for FFI threads
    /// (`blocking_read`; never call from the async runtime).
    pub fn masternode_list_summaries_blocking(&self) -> Option<Vec<MasternodeListSummary>> {
        let list = {
            let client_guard = self.client.blocking_read();
            client_guard.as_ref()?.latest_masternode_list_blocking()?
        };
        Some(MasternodeListSummary::all_from_list(&list))
    }

    /// Get the current sync progress.
    ///
    /// Returns `None` if the SPV client is not running.
    pub async fn sync_progress(&self) -> Option<SyncProgress> {
        let client_guard = self.client.read().await;
        let client = client_guard.as_ref()?;
        Some(client.progress().await)
    }

    /// Read the unix-seconds block time of the SPV header storage's
    /// current tip.
    pub async fn tip_block_time(&self) -> Option<u32> {
        let client_guard = self.client.read().await;
        let tip = client_guard.as_ref()?.tip_header().await?;
        Some(tip.header().time)
    }

    /// What the SPV header store holds at `height`.
    pub async fn header_hash_at(&self, height: u32) -> HeaderLookup {
        let client_guard = self.client.read().await;
        let Some(client) = client_guard.as_ref() else {
            return HeaderLookup::Unreadable("SPV client not running".to_string());
        };
        match client.header_at(height).await {
            Ok(Some(header)) => HeaderLookup::Found(*header.hash()),
            Ok(None) => HeaderLookup::Absent,
            Err(e) => HeaderLookup::Unreadable(e.to_string()),
        }
    }

    /// Clear all persisted SPV storage (headers, filters, state).
    ///
    /// A running client is stopped first, as by [`Self::stop`], and stays
    /// stopped: start SPV again to resync. Nothing is cleared unless that
    /// stop completes.
    pub async fn clear_storage(&self) -> Result<(), PlatformWalletError> {
        self.clear_storage_with(|client| async move { client.stop().await })
            .await
    }

    async fn clear_storage_with<F, Fut>(&self, stop_client: F) -> Result<(), PlatformWalletError>
    where
        F: FnOnce(SpvClient) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let mut shutdown = self.shutdown.lock().await;
        self.stop_locked(&mut shutdown, stop_client).await?;

        let config = self.last_config.read().await.clone().ok_or_else(|| {
            PlatformWalletError::SpvError(
                "SPV storage location unknown; start the client at least once before clearing"
                    .to_string(),
            )
        })?;

        let config = config.without_filters().without_masternodes();
        let network_manager = PeerNetworkManager::new(&config).await;
        let client: SpvClient = DashSpvClient::new(
            config,
            network_manager,
            Arc::clone(&self.wallet_manager),
            Vec::new(),
        )
        .await
        .map_err(|e| PlatformWalletError::SpvError(e.to_string()))?;
        client
            .clear_storage()
            .await
            .map_err(|e| PlatformWalletError::SpvError(e.to_string()))
    }

    /// Update the running SPV client's configuration.
    ///
    /// The network cannot be changed on a running client.
    pub async fn update_config(&self, config: ClientConfig) -> Result<(), PlatformWalletError> {
        let client_guard = self.client.read().await;
        let client = client_guard.as_ref().ok_or(PlatformWalletError::SpvError(
            "SPV Client not started".to_string(),
        ))?;

        client
            .update_config(config)
            .await
            .map_err(|e| PlatformWalletError::SpvError(e.to_string()))
    }
}

fn masternodes_by_voting_key(list: &MasternodeList, voting_key_id: &PubkeyHash) -> Vec<[u8; 32]> {
    list.masternodes
        .values()
        .filter(|qualified| qualified.masternode_list_entry.key_id_voting == *voting_key_id)
        .map(|qualified| {
            let mut out = [0u8; 32];
            out.copy_from_slice(qualified.masternode_list_entry.pro_reg_tx_hash.as_ref());
            out
        })
        .collect()
}

#[cfg(test)]
mod masternodes_by_voting_key_tests {
    use dashcore::bls_sig_utils::BLSPublicKey;
    use dashcore::sml::masternode_list_entry::{
        EntryMasternodeType, MasternodeListEntry, MasternodeNetInfo,
    };
    use dashcore::{BlockHash, ProTxHash, PubkeyHash};
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

    use super::{masternodes_by_voting_key, MasternodeList};

    fn list_from(entries: Vec<(u8, [u8; 20])>) -> MasternodeList {
        let masternodes: dashcore::sml::masternode_list::MasternodeMap = entries
            .into_iter()
            .map(|(seed, voting_key_id)| {
                let mut hash_bytes = [0u8; 32];
                hash_bytes[0] = seed;
                let pro_tx_hash = ProTxHash::from_byte_array(hash_bytes);
                let entry = MasternodeListEntry {
                    version: 1,
                    pro_reg_tx_hash: pro_tx_hash,
                    confirmed_hash: None,
                    service_address: MasternodeNetInfo::Legacy(SocketAddr::V4(SocketAddrV4::new(
                        Ipv4Addr::new(10, 0, 0, seed),
                        9999,
                    ))),
                    operator_public_key: BLSPublicKey::from([0u8; 48]),
                    key_id_voting: PubkeyHash::from_byte_array(voting_key_id),
                    is_valid: true,
                    mn_type: EntryMasternodeType::Regular,
                };
                (pro_tx_hash, std::sync::Arc::new(entry.into()))
            })
            .collect();
        MasternodeList::build(
            masternodes,
            std::collections::BTreeMap::new(),
            BlockHash::from_byte_array([0u8; 32]),
            0,
        )
        .build()
    }

    #[test]
    fn collects_every_masternode_sharing_a_voting_key() {
        let key_a = [0xAAu8; 20];
        let key_b = [0xBBu8; 20];
        let list = list_from(vec![(1, key_a), (2, key_b), (3, key_a)]);

        let mut matched = masternodes_by_voting_key(&list, &PubkeyHash::from_byte_array(key_a));
        matched.sort_by_key(|hash| hash[0]);
        assert_eq!(matched.len(), 2, "both key-A masternodes must be returned");
        assert_eq!(matched[0][0], 1);
        assert_eq!(matched[1][0], 3);
    }

    #[test]
    fn returns_the_single_masternode_for_an_unshared_voting_key() {
        let key_a = [0xAAu8; 20];
        let key_b = [0xBBu8; 20];
        let list = list_from(vec![(1, key_a), (2, key_b), (3, key_a)]);

        let matched = masternodes_by_voting_key(&list, &PubkeyHash::from_byte_array(key_b));
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0][0], 2);
    }

    #[test]
    fn returns_empty_when_no_masternode_uses_the_voting_key() {
        let list = list_from(vec![(1, [0xAAu8; 20]), (2, [0xBBu8; 20])]);

        let matched = masternodes_by_voting_key(&list, &PubkeyHash::from_byte_array([0xCCu8; 20]));
        assert!(
            matched.is_empty(),
            "an unused voting key must match nothing"
        );
    }

    #[test]
    fn returns_empty_for_an_empty_masternode_list() {
        let list = list_from(vec![]);

        let matched = masternodes_by_voting_key(&list, &PubkeyHash::from_byte_array([0xAAu8; 20]));
        assert!(matched.is_empty());
    }
}

impl std::fmt::Debug for SpvRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpvRuntime")
            .field("is_started", &self.is_started())
            .finish()
    }
}

#[cfg(test)]
mod tests;
