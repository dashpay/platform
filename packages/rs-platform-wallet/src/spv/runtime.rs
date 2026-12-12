//! SPV client runtime — manages the `DashSpvClient` lifecycle.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use dash_spv::error::{NetworkError, SpvError};
use dash_spv::network::PeerNetworkManager;
use dash_spv::{
    BroadcastResult, ClientConfig, DashSpvClient, EventHandler, SyncProgress, SyncState,
};
use dashcore::blockdata::transaction::special_transaction::coinbase::CoinbasePayload;
use dashcore::sml::llmq_entry_verification::LLMQEntryVerificationStatus;
use dashcore::sml::llmq_type::LLMQType;
use dashcore::sml::masternode_list::MasternodeList;
use dashcore::sml::masternode_list_entry::MasternodeListEntry;
use dashcore::{PubkeyHash, QuorumHash, Transaction};
use key_wallet_manager::WalletManager;
use tokio::sync::{Notify, RwLock, RwLockReadGuard};
use tokio::task::{JoinError, JoinHandle};

use crate::broadcaster::BroadcastError;
use crate::error::PlatformWalletError;
use crate::events::PlatformEventManager;
use crate::masternode::list::{CurrentMasternodeList, MasternodeListSummary};
use crate::spv::peers::{classify_peers, PeerTracker, SpvPeerInfo};
use crate::util::lock_unpoisoned;
use crate::wallet::asset_lock::sync::locate::HeaderLookup;
use crate::wallet::platform_wallet::PlatformWalletInfo;

type SpvClient = DashSpvClient<WalletManager<PlatformWalletInfo>, PeerNetworkManager>;

/// Convert a display-order proof quorum hash into the masternode engine's
/// internal (little-endian) lookup key.
fn quorum_lookup_key(display_order: [u8; 32]) -> QuorumHash {
    let mut internal_order = display_order;
    internal_order.reverse();
    QuorumHash::from_byte_array(internal_order)
}

/// Maximum blocks the newest masternode list may trail the header tip while
/// SPV still counts as synced.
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

/// A quorum public key from the SPV masternode state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpvQuorumPublicKey {
    /// The quorum's BLS public key.
    pub public_key: [u8; 48],
    /// Verification status; never `Invalid`. Only `Verified` may verify Platform proofs.
    pub status: LLMQEntryVerificationStatus,
}

/// Maximum wait per stop call; owned teardown continues after this deadline.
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
/// # Lifecycle
///
/// [`start`](Self::start) requires a stopped runtime. [`stop`](Self::stop) is
/// idempotent; once it returns `Ok`, no SPV task runs and storage is released.
/// - [`PlatformWalletError::ShutdownIncomplete`]: teardown outlived the wait
///   and continues; retry `stop`.
/// - [`PlatformWalletError::SpvProcessRestartRequired`]: startup or teardown
///   panicked; all later lifecycle calls fail until process restart.
pub struct SpvRuntime {
    event_manager: Arc<PlatformEventManager>,
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    client: RwLock<Option<SpvClient>>,
    last_config: RwLock<Option<ClientConfig>>,
    task: Mutex<Option<JoinHandle<()>>>,
    /// Serializes client construction, run-loop spawning, stop, and clear.
    shutdown: tokio::sync::Mutex<Shutdown>,
    /// Set once by [`release_owner`](Self::release_owner) when the owning
    /// manager is being destroyed. Checked under `shutdown` without acquiring
    /// any external registry lock.
    owner_released: AtomicBool,
    peer_tracker: Arc<PeerTracker>,
    /// Monotonic count of successful starts; see [`Self::run_session`].
    run_sessions: AtomicU64,
    /// Woken when client start or `PeersUpdated` can make broadcast ready.
    readiness_changed: Arc<Notify>,
}

/// Classify a failure from `broadcast_transaction_and_wait`: `NotConnected`
/// fires before any bytes leave the process (`Rejected`); everything else
/// stays `MaybeSent`.
fn classify_spv_send_error(error: SpvError) -> BroadcastError {
    match error {
        SpvError::Network(NetworkError::NotConnected) => BroadcastError::Rejected {
            reason: "SPV broadcast not sent: no connected peers".to_string(),
        },
        other => BroadcastError::MaybeSent {
            reason: format!("SPV acceptance check failed: {other}"),
        },
    }
}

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

    async fn client_guard(&self) -> Result<RwLockReadGuard<'_, SpvClient>, PlatformWalletError> {
        RwLockReadGuard::try_map(self.client.read().await, Option::as_ref)
            .map_err(|_| PlatformWalletError::SpvError("SPV Client not started".to_string()))
    }

    async fn client_guard_opt(&self) -> Option<RwLockReadGuard<'_, SpvClient>> {
        RwLockReadGuard::try_map(self.client.read().await, Option::as_ref).ok()
    }

    async fn latest_masternode_list(&self) -> Option<MasternodeList> {
        self.client_guard_opt()
            .await?
            .latest_masternode_list()
            .await
    }

    fn with_masternode_list_blocking<T>(&self, f: impl FnOnce(&MasternodeList) -> T) -> Option<T> {
        let list = self
            .client
            .blocking_read()
            .as_ref()?
            .latest_masternode_list_blocking()?;
        Some(f(&list))
    }

    /// Start SPV sync. Fails with `InvalidParameter` if `config.network` does
    /// not match the wallet manager's network.
    pub async fn start(&self, config: ClientConfig) -> Result<(), PlatformWalletError> {
        self.ensure_startable(&config).await?;
        let shutdown = self.shutdown.lock().await;
        self.start_locked(config, &shutdown).await
    }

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

    /// Start SPV sync and publish its run loop atomically under the shutdown
    /// lock. Returns `Ok(false)` (stopping any newly constructed client) if
    /// the owner was released before publication.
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

    /// Mark the owning manager as being torn down so racing starts bail out.
    pub fn release_owner(&self) {
        self.owner_released.store(true, Ordering::SeqCst);
    }

    /// Whether [`release_owner`](Self::release_owner) has been called.
    pub fn owner_released(&self) -> bool {
        self.owner_released.load(Ordering::SeqCst)
    }

    async fn start_locked(
        &self,
        config: ClientConfig,
        shutdown: &Shutdown,
    ) -> Result<(), PlatformWalletError> {
        if self.client.read().await.is_some() {
            return Err(PlatformWalletError::SpvAlreadyRunning);
        }
        self.ensure_joined(shutdown)?;

        let network_manager = PeerNetworkManager::new(&config).await;
        let event_handlers: Vec<Arc<dyn EventHandler>> = vec![
            Arc::clone(&self.event_manager) as Arc<dyn EventHandler>,
            Arc::clone(&self.peer_tracker) as Arc<dyn EventHandler>,
        ];
        let retained_config = config.clone();

        // TODO(dashpay/rust-dashcore#1103): pin upstream fork-work guard once landed.
        let spv_client = DashSpvClient::new(
            config,
            network_manager,
            Arc::clone(&self.wallet_manager),
            event_handlers,
        )
        .await
        .map_err(|e| PlatformWalletError::SpvError(e.to_string()))?;

        {
            let mut client = self.client.write().await;
            *client = Some(spv_client);
            *self.last_config.write().await = Some(retained_config);
            self.run_sessions.fetch_add(1, Ordering::Relaxed);
        }
        self.readiness_changed.notify_waiters();

        Ok(())
    }

    /// Monotonic counter incremented on every successful [`start`](Self::start).
    pub fn run_session(&self) -> u64 {
        self.run_sessions.load(Ordering::Relaxed)
    }

    fn ensure_no_live_run_loop(&self) -> Result<(), PlatformWalletError> {
        let shutdown = self.shutdown.try_lock().map_err(|_| {
            PlatformWalletError::SpvError(
                "an SPV start or stop is still in progress; wait for it before starting SPV"
                    .to_string(),
            )
        })?;
        self.ensure_joined(&shutdown)
    }

    fn ensure_joined(&self, shutdown: &Shutdown) -> Result<(), PlatformWalletError> {
        match shutdown {
            Shutdown::Idle => {}
            Shutdown::Running(_) => {
                return Err(PlatformWalletError::ShutdownIncomplete(
                    "SPV teardown is still running; stop SPV again before starting it".to_string(),
                ));
            }
            Shutdown::Failed(error) => {
                return Err(PlatformWalletError::SpvProcessRestartRequired(
                    error.clone(),
                ));
            }
        }
        if self.task_slot().is_some() {
            return Err(PlatformWalletError::ShutdownIncomplete(
                "SPV startup has not been joined; stop SPV before restarting it".to_string(),
            ));
        }
        Ok(())
    }

    fn task_slot(&self) -> MutexGuard<'_, Option<JoinHandle<()>>> {
        lock_unpoisoned(&self.task)
    }

    /// Check whether the SPV client has been started.
    pub fn is_started(&self) -> bool {
        self.client.try_read().map(|c| c.is_some()).unwrap_or(false)
    }

    /// Whether sync is running and headers + masternodes are synced to tip.
    pub async fn is_ready(&self) -> bool {
        if !self.is_running() {
            return false;
        }
        self.sync_progress()
            .await
            .is_some_and(|progress| is_synced_to_tip(&progress))
    }

    /// Whether SPV sync is running or starting. Non-blocking so event handlers
    /// may call it.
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

    /// Wait (push-driven, cancel-safe, saturating deadline) until a broadcast
    /// can reach the network or `timeout` elapses.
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

    /// Broadcast a transaction through SPV peers and wait for dash-spv's
    /// network-acceptance verdict.
    pub(crate) async fn broadcast_transaction_and_wait(
        &self,
        tx: &Transaction,
        timeout: Option<Duration>,
    ) -> Result<BroadcastResult, BroadcastError> {
        let client = self
            .client_guard_opt()
            .await
            .ok_or(BroadcastError::Rejected {
                reason: "SPV broadcast not sent: client not started".to_string(),
            })?;
        client
            .broadcast_transaction_and_wait(tx, timeout)
            .await
            .map_err(classify_spv_send_error)
    }

    /// Look up a `Verified` quorum public key for Platform proof verification.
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

    /// Look up a quorum public key and its dash-spv verification status.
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

        let client = self.client_guard().await?;
        let quorum = client
            .get_quorum_at_height(height, llmq_type, quorum_lookup_key(quorum_hash))
            .await
            .map_err(|e| PlatformWalletError::SpvError(e.to_string()))?;

        Ok(SpvQuorumPublicKey {
            public_key: *quorum.quorum_entry.quorum_public_key.as_ref(),
            status: quorum.verified,
        })
    }

    async fn run(&self) -> Result<(), PlatformWalletError> {
        let client = (*self.client_guard().await?).clone();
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
            if let Some(client) = self.client.write().await.take() {
                client.stop().await;
            }
            self.peer_tracker.clear();
        }
        result
    }

    /// Stop SPV sync, waiting up to 15 seconds for startup and teardown.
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
            // Never cancel upstream run/stop: they may own callback tasks.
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
                    ));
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
        *self.task_slot() = Some(tokio::spawn(async move {
            if let Err(e) = this.run().await {
                tracing::warn!("SpvRuntime background startup failed: {}", e);
            }
        }));
    }

    /// Currently connected peers, classified against the masternode list.
    pub async fn connected_peers(&self) -> Vec<SpvPeerInfo> {
        // Hold client guard before snapshotting peers so concurrent `stop()`
        // cannot clear the client under us.
        let Some(client) = self.client_guard_opt().await else {
            return Vec::new();
        };
        let addresses = self.peer_tracker.snapshot();
        if addresses.is_empty() {
            return Vec::new();
        }
        let list = client.latest_masternode_list().await;
        drop(client);
        classify_peers(&addresses, list.as_ref())
    }

    /// Blocking snapshot of the current DML mapping internal-order proTxHash -> `is_valid`.
    /// Must run off the async runtime.
    pub fn masternode_validity_snapshot_blocking(&self) -> Option<HashMap<[u8; 32], bool>> {
        self.with_masternode_list_blocking(|list| {
            list.masternodes
                .values()
                .map(|qualified| {
                    let entry = &qualified.masternode_list_entry;
                    let mut pro_tx = [0u8; 32];
                    pro_tx.copy_from_slice(entry.pro_reg_tx_hash.as_ref());
                    (pro_tx, entry.is_valid)
                })
                .collect()
        })
    }

    /// Blocking lookup of internal-order proTxHashes whose voting key matches
    /// `voting_key_id`. Must run off the async runtime.
    pub fn masternodes_by_voting_key_blocking(&self, voting_key_id: &PubkeyHash) -> Vec<[u8; 32]> {
        self.with_masternode_list_blocking(|list| masternodes_by_voting_key(list, voting_key_id))
            .unwrap_or_default()
    }

    /// Snapshot of the current-tip deterministic masternode list as summaries.
    pub async fn masternode_list_summaries(&self) -> Option<Vec<MasternodeListSummary>> {
        self.latest_masternode_list()
            .await
            .map(|list| MasternodeListSummary::all_from_list(&list))
    }

    /// Raw entries of the current-tip deterministic masternode list.
    pub(crate) async fn masternode_list_entries(&self) -> Option<Vec<MasternodeListEntry>> {
        self.latest_masternode_list().await.map(|list| {
            list.masternodes
                .values()
                .map(|qualified| qualified.masternode_list_entry.clone())
                .collect()
        })
    }

    /// [`Self::masternode_list_summaries`], gated on [`Self::is_ready`].
    pub(crate) async fn current_masternode_list_summaries(
        &self,
    ) -> Option<Vec<MasternodeListSummary>> {
        self.current_masternode_list()
            .await
            .ok()
            .map(|list| list.summaries)
    }

    /// Masternode list with its height, only while following the chain.
    pub async fn current_masternode_list(
        &self,
    ) -> Result<CurrentMasternodeList, PlatformWalletError> {
        self.while_following_the_chain(async {
            self.latest_masternode_list()
                .await
                .map(|list| CurrentMasternodeList::from_list(&list))
        })
        .await
        .ok_or(PlatformWalletError::MasternodeListUnavailable)
    }

    /// [`Self::masternode_list_entries`], gated on [`Self::is_ready`].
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

    /// Latest coinbase payload proved by a masternode list diff.
    pub(crate) async fn latest_coinbase(&self) -> Option<CoinbasePayload> {
        self.client_guard_opt().await?.latest_coinbase().await
    }

    /// Blocking twin of [`Self::masternode_list_summaries`] for FFI threads.
    pub fn masternode_list_summaries_blocking(&self) -> Option<Vec<MasternodeListSummary>> {
        self.with_masternode_list_blocking(MasternodeListSummary::all_from_list)
    }

    /// Get the current sync progress, or `None` if not started.
    pub async fn sync_progress(&self) -> Option<SyncProgress> {
        Some(self.client_guard_opt().await?.progress().await)
    }

    /// Unix-seconds timestamp of the SPV header store's current tip.
    pub async fn tip_block_time(&self) -> Option<u32> {
        Some(
            self.client_guard_opt()
                .await?
                .tip_header()
                .await?
                .header()
                .time,
        )
    }

    /// Look up the stored header hash at `height`.
    pub async fn header_hash_at(&self, height: u32) -> HeaderLookup {
        let Some(client) = self.client_guard_opt().await else {
            return HeaderLookup::Unreadable("SPV client not running".to_string());
        };
        match client.header_at(height).await {
            Ok(Some(header)) => HeaderLookup::Found(*header.hash()),
            Ok(None) => HeaderLookup::Absent,
            Err(e) => HeaderLookup::Unreadable(e.to_string()),
        }
    }

    /// Stop any running client and clear all persisted SPV storage.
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
    pub async fn update_config(&self, config: ClientConfig) -> Result<(), PlatformWalletError> {
        self.client_guard()
            .await?
            .update_config(config)
            .await
            .map_err(|e| PlatformWalletError::SpvError(e.to_string()))
    }
}

/// Internal-order proTxHashes in `list` whose `key_id_voting` matches `voting_key_id`.
/// Local mirror of upstream rust-dashcore#916 (tracked in dashpay/platform#4262).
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

impl fmt::Debug for SpvRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpvRuntime")
            .field("is_started", &self.is_started())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::future::Future;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
    use std::pin::{pin, Pin};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, Weak};
    use std::task::{Context, Waker};
    use std::time::Duration;

    use dash_spv::error::{NetworkError, SpvError};
    use dash_spv::network::NetworkEvent;
    use dash_spv::{
        BlockHeadersProgress, ClientConfig, EventHandler, MasternodesProgress, SyncProgress,
        SyncState,
    };
    use dashcore::blockdata::constants::genesis_block;
    use dashcore::bls_sig_utils::{BLSPublicKey, BLSSignature};
    use dashcore::hash_types::QuorumVVecHash;
    use dashcore::sml::llmq_entry_verification::{
        LLMQEntryVerificationSkipStatus, LLMQEntryVerificationStatus,
    };
    use dashcore::sml::llmq_type::LLMQType;
    use dashcore::sml::masternode_list::{MasternodeList, MasternodeMap};
    use dashcore::sml::masternode_list_entry::{
        EntryMasternodeType, MasternodeListEntry, MasternodeNetInfo,
    };
    use dashcore::sml::quorum_entry::qualified_quorum_entry::QualifiedQuorumEntry;
    use dashcore::sml::quorum_validation_error::QuorumValidationError;
    use dashcore::transaction::special_transaction::quorum_commitment::QuorumEntry;
    use dashcore::{BlockHash, Network, ProTxHash, PubkeyHash, QuorumHash, Transaction};
    use key_wallet_manager::WalletManager;
    use tokio::sync::RwLock;

    use super::{
        classify_spv_send_error, is_synced_to_tip, masternodes_by_voting_key, quorum_lookup_key,
        SpvRuntime, MASTERNODE_LIST_TIP_LAG,
    };
    use crate::broadcaster::BroadcastError;
    use crate::error::PlatformWalletError;
    use crate::events::{PlatformEventHandler, PlatformEventManager};
    use crate::wallet::asset_lock::sync::locate::HeaderLookup;
    use crate::wallet::platform_wallet::PlatformWalletInfo;

    const QUORUM_FIXTURE_PLATFORM_HASH: [u8; 32] = [
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
        25, 26, 27, 28, 29, 30, 31,
    ];
    const QUORUM_FIXTURE_HEIGHT: u32 = 1_000;

    fn voting_key_list(entries: &[(u8, [u8; 20])]) -> MasternodeList {
        let masternodes: MasternodeMap = entries
            .iter()
            .map(|&(seed, voting_key_id)| {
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
                (pro_tx_hash, Arc::new(entry.into()))
            })
            .collect();
        MasternodeList::build(
            masternodes,
            BTreeMap::new(),
            BlockHash::from_byte_array([0u8; 32]),
            0,
        )
        .build()
    }

    #[test]
    fn masternodes_by_voting_key_handles_shared_unique_missing_and_empty() {
        let (key_a, key_b) = ([0xAAu8; 20], [0xBBu8; 20]);
        let list = voting_key_list(&[(1, key_a), (2, key_b), (3, key_a)]);
        let mut matched_a = masternodes_by_voting_key(&list, &PubkeyHash::from_byte_array(key_a));
        matched_a.sort_by_key(|hash| hash[0]);
        assert_eq!(
            matched_a.iter().map(|h| h[0]).collect::<Vec<_>>(),
            vec![1, 3]
        );
        let matched_b = masternodes_by_voting_key(&list, &PubkeyHash::from_byte_array(key_b));
        assert_eq!(matched_b.iter().map(|h| h[0]).collect::<Vec<_>>(), vec![2]);
        assert!(
            masternodes_by_voting_key(&list, &PubkeyHash::from_byte_array([0xCCu8; 20])).is_empty()
        );
        assert!(masternodes_by_voting_key(
            &voting_key_list(&[]),
            &PubkeyHash::from_byte_array(key_a)
        )
        .is_empty());
    }

    fn unstarted_runtime() -> SpvRuntime {
        let wallet_manager = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
            Network::Testnet,
        )));
        SpvRuntime::new(wallet_manager, Arc::new(PlatformEventManager::new(vec![])))
    }

    fn offline_config(storage: &tempfile::TempDir) -> ClientConfig {
        ClientConfig::testnet()
            .with_storage_path(storage.path())
            .with_restrict_to_configured_peers(true)
    }

    async fn offline_runtime() -> (Arc<SpvRuntime>, tempfile::TempDir) {
        let storage = tempfile::tempdir().unwrap();
        let runtime = Arc::new(unstarted_runtime());
        runtime.start(offline_config(&storage)).await.unwrap();
        (runtime, storage)
    }

    async fn wait_until(what: &str, ready: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !ready() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    }

    fn is_retryable(result: &Result<(), PlatformWalletError>) -> bool {
        matches!(result, Err(PlatformWalletError::ShutdownIncomplete(_)))
    }

    fn needs_restart(result: &Result<(), PlatformWalletError>) -> bool {
        matches!(
            result,
            Err(PlatformWalletError::SpvProcessRestartRequired(_))
        )
    }

    fn dummy_tx() -> Transaction {
        Transaction {
            version: 2,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        }
    }

    fn one_peer_connected() -> NetworkEvent {
        NetworkEvent::PeersUpdated {
            addresses: vec![SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(1, 2, 3, 4)),
                19999,
            )],
            best_height: 1_100_000,
        }
    }

    async fn parked_readiness_wait(runtime: &Arc<SpvRuntime>) -> tokio::task::JoinHandle<bool> {
        let waiter = {
            let runtime = Arc::clone(runtime);
            tokio::spawn(async move { runtime.wait_until_ready(Duration::from_secs(30)).await })
        };
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        assert!(!waiter.is_finished(), "the wait must park while not ready");
        waiter
    }

    async fn run_offline(runtime: &Arc<SpvRuntime>) {
        runtime.spawn_run_loop();
        wait_until("the startup task to finish", || {
            runtime
                .task
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|task| task.is_finished())
        })
        .await;
    }

    async fn hold_quorum(runtime: &SpvRuntime, status: LLMQEntryVerificationStatus) {
        let engine = {
            let client = runtime.client.read().await;
            dash_spv::test_utils::masternode_list_engine(client.as_ref().unwrap()).unwrap()
        };
        let quorum_hash = quorum_lookup_key(QUORUM_FIXTURE_PLATFORM_HASH);
        let mut quorum: QualifiedQuorumEntry = QuorumEntry {
            version: 2,
            llmq_type: LLMQType::Llmqtype25_67,
            quorum_hash,
            quorum_index: None,
            signers: vec![true; 4],
            valid_members: vec![true; 4],
            quorum_public_key: BLSPublicKey::from([9; 48]),
            quorum_vvec_hash: QuorumVVecHash::all_zeros(),
            threshold_sig: BLSSignature::from([1; 96]),
            all_commitment_aggregated_signature: BLSSignature::from([1; 96]),
        }
        .into();
        quorum.verified = status;
        let quorums = BTreeMap::from([(
            LLMQType::Llmqtype25_67,
            BTreeMap::from([(quorum_hash, Arc::new(quorum))]),
        )]);
        let list = MasternodeList::build(
            BTreeMap::new(),
            quorums,
            BlockHash::from_byte_array([3; 32]),
            QUORUM_FIXTURE_HEIGHT,
        )
        .build();
        engine
            .write()
            .await
            .masternode_lists
            .insert(QUORUM_FIXTURE_HEIGHT, list);
    }

    fn synced_progress(tip: u32, list_height: u32) -> SyncProgress {
        let mut headers = BlockHeadersProgress::default();
        headers.set_state(SyncState::Synced);
        headers.update_tip_height(tip);
        let mut masternodes = MasternodesProgress::default();
        masternodes.set_state(SyncState::Synced);
        masternodes.update_block_header_tip_height(tip);
        masternodes.update_current_height(list_height);
        let mut progress = SyncProgress::default();
        progress.update_headers(headers);
        progress.update_masternodes(masternodes);
        progress
    }

    fn park_task(runtime: &SpvRuntime) -> tokio::sync::oneshot::Sender<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        *runtime.task.lock().unwrap() = Some(tokio::spawn(async move {
            let _ = rx.await;
        }));
        tx
    }

    fn spawn_stop(
        runtime: &Arc<SpvRuntime>,
    ) -> tokio::task::JoinHandle<Result<(), PlatformWalletError>> {
        let runtime = Arc::clone(runtime);
        tokio::spawn(async move { runtime.stop().await })
    }

    async fn wait_task_taken(runtime: &SpvRuntime) {
        wait_until("stop to take task", || {
            runtime.task.lock().unwrap().is_none()
        })
        .await;
    }

    #[tokio::test]
    async fn should_refuse_a_start_while_a_parked_run_loop_is_live() {
        let runtime = unstarted_runtime();
        let release_tx = park_task(&runtime);

        let result = runtime.start(ClientConfig::testnet()).await;
        assert!(is_retryable(&result), "got {result:?}");
        assert!(!runtime.is_started());
        assert!(runtime.task.lock().unwrap().is_some());
        let _ = release_tx.send(());
    }

    #[tokio::test]
    async fn should_refuse_a_start_while_a_stop_is_joining_the_run_loop() {
        let runtime = Arc::new(unstarted_runtime());
        let release_tx = park_task(&runtime);

        let stopping = spawn_stop(&runtime);
        wait_task_taken(&runtime).await;

        let result = runtime.start(ClientConfig::testnet()).await;
        assert!(matches!(result, Err(PlatformWalletError::SpvError(_))));
        assert!(!runtime.is_started());

        release_tx.send(()).unwrap();
        stopping.await.unwrap().unwrap();
        assert!(runtime.ensure_no_live_run_loop().is_ok());
    }

    #[tokio::test]
    async fn should_not_finish_a_second_stop_while_the_first_is_joining() {
        let runtime = Arc::new(unstarted_runtime());
        let release_tx = park_task(&runtime);

        let first = spawn_stop(&runtime);
        wait_task_taken(&runtime).await;

        let second = spawn_stop(&runtime);
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert!(!second.is_finished());

        release_tx.send(()).unwrap();
        first.await.unwrap().unwrap();
        second.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn should_join_a_completed_startup_before_allowing_restart() {
        let runtime = unstarted_runtime();
        let exited = tokio::spawn(async {});
        wait_until("exited task", || exited.is_finished()).await;
        *runtime.task.lock().unwrap() = Some(exited);

        assert!(runtime.ensure_no_live_run_loop().is_err());
        runtime.stop().await.unwrap();
        assert!(runtime.ensure_no_live_run_loop().is_ok());
        assert!(runtime.task.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn should_retain_client_after_successful_startup() {
        let (runtime, _storage) = offline_runtime().await;
        runtime.finish_startup(Ok(())).await.unwrap();
        *runtime.task.lock().unwrap() = Some(tokio::spawn(async {}));
        assert!(matches!(
            runtime.start(ClientConfig::testnet()).await,
            Err(PlatformWalletError::SpvAlreadyRunning)
        ));
        let retained = runtime.is_started();
        let progress = runtime.sync_progress().await;
        let broadcast = runtime
            .broadcast_transaction_and_wait(&dummy_tx(), None)
            .await;
        assert!(matches!(
            broadcast,
            Err(BroadcastError::Rejected { reason }) if reason.contains("no connected peers")
        ));
        runtime.stop().await.unwrap();
        assert!(retained);
        assert!(progress.is_some());
    }

    #[tokio::test]
    async fn should_track_shutdown_after_stop_caller_is_cancelled() {
        let runtime = Arc::new(unstarted_runtime());
        let release = park_task(&runtime);
        let stopping = spawn_stop(&runtime);
        wait_task_taken(&runtime).await;
        stopping.abort();
        let _ = stopping.await;
        let blocked = runtime.ensure_no_live_run_loop().is_err();
        let retry = tokio::time::timeout(Duration::from_millis(10), runtime.stop()).await;
        let _ = release.send(());
        runtime.stop().await.unwrap();
        assert!(blocked);
        assert!(retry.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn should_leave_no_storage_writer_after_clearing_a_client_that_never_ran() {
        let (runtime, storage) = offline_runtime().await;
        runtime.clear_storage().await.unwrap();
        std::fs::remove_dir_all(storage.path()).unwrap();
        tokio::time::sleep(Duration::from_secs(11)).await;
        assert!(
            !storage.path().exists(),
            "a storage writer outlived its client"
        );
    }

    #[tokio::test]
    async fn quorum_lookup_reports_status_verifies_proof_keys_and_validates_type() {
        let (runtime, _storage) = offline_runtime().await;
        let (h, ht) = (QUORUM_FIXTURE_PLATFORM_HASH, QUORUM_FIXTURE_HEIGHT);
        for status in [
            LLMQEntryVerificationStatus::Unknown,
            LLMQEntryVerificationStatus::Skipped(
                LLMQEntryVerificationSkipStatus::NotMarkedForVerification,
            ),
            LLMQEntryVerificationStatus::Skipped(LLMQEntryVerificationSkipStatus::MissedList(992)),
        ] {
            hold_quorum(&runtime, status.clone()).await;
            let q = runtime
                .get_quorum_public_key_with_status(6, h, ht)
                .await
                .unwrap();
            assert_eq!((q.public_key, q.status), ([9; 48], status.clone()));
            match runtime.get_quorum_public_key(6, h, ht).await {
                Err(PlatformWalletError::QuorumNotVerified {
                    quorum_type,
                    quorum_hash,
                    status: got,
                }) => {
                    assert_eq!((quorum_type, quorum_hash, got), (6, h, status));
                }
                other => panic!("expected QuorumNotVerified, got {other:?}"),
            }
        }

        hold_quorum(&runtime, LLMQEntryVerificationStatus::Verified).await;
        let q = runtime
            .get_quorum_public_key_with_status(6, h, ht)
            .await
            .unwrap();
        assert_eq!(
            (q.public_key, q.status),
            ([9; 48], LLMQEntryVerificationStatus::Verified)
        );
        assert_eq!(
            runtime.get_quorum_public_key(6, h, ht).await.unwrap(),
            [9; 48]
        );
        assert!(matches!(
            runtime.get_quorum_public_key(6, [0xee; 32], ht).await,
            Err(PlatformWalletError::SpvError(_))
        ));

        for quorum_type in [0, 7, 255, 6 + 256, u32::MAX] {
            assert!(matches!(
                runtime
                    .get_quorum_public_key_with_status(quorum_type, h, ht)
                    .await,
                Err(PlatformWalletError::InvalidParameter(_))
            ));
            assert!(matches!(
                runtime.get_quorum_public_key(quorum_type, h, ht).await,
                Err(PlatformWalletError::InvalidParameter(_))
            ));
        }

        hold_quorum(
            &runtime,
            LLMQEntryVerificationStatus::Invalid(QuorumValidationError::InvalidQuorumPublicKey),
        )
        .await;
        assert!(runtime
            .get_quorum_public_key_with_status(6, h, ht)
            .await
            .is_err());
        assert!(matches!(
            runtime.get_quorum_public_key(6, h, ht).await,
            Err(PlatformWalletError::SpvError(_))
        ));
    }

    #[test]
    fn should_not_be_ready_while_the_masternode_list_trails_the_header_tip() {
        let tip = 1_100_000;
        assert!(is_synced_to_tip(&synced_progress(tip, tip)));
        assert!(is_synced_to_tip(&synced_progress(
            tip,
            tip - MASTERNODE_LIST_TIP_LAG
        )));
        assert!(!is_synced_to_tip(&synced_progress(
            tip,
            tip - MASTERNODE_LIST_TIP_LAG - 1
        )));
        assert!(!is_synced_to_tip(&synced_progress(tip, 0)));
    }

    #[tokio::test]
    async fn should_publish_the_run_loop_before_a_concurrent_stop_can_run() {
        type StopFuture = Pin<Box<dyn Future<Output = Result<(), PlatformWalletError>> + Send>>;

        let storage = tempfile::tempdir().unwrap();
        let runtime = Arc::new(unstarted_runtime());
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<StopFuture>();
        let stopper = Arc::clone(&runtime);

        let published = runtime
            .start_and_spawn(offline_config(&storage), move || {
                let mut racing: StopFuture = Box::pin(async move { stopper.stop().await });
                let mut cx = Context::from_waker(Waker::noop());
                assert!(racing.as_mut().poll(&mut cx).is_pending());
                stop_tx.send(racing).unwrap();
                true
            })
            .await
            .unwrap();
        assert!(published);

        stop_rx.try_recv().unwrap().await.unwrap();
        assert!(!runtime.is_started());
        runtime.start(offline_config(&storage)).await.unwrap();
        runtime.stop().await.unwrap();
    }

    #[tokio::test]
    async fn start_rejects_wrong_network_zero_port_peers_and_released_owner() {
        let storage = tempfile::tempdir().unwrap();
        let runtime = Arc::new(unstarted_runtime());

        // Network mismatch.
        let mainnet = ClientConfig::mainnet()
            .with_storage_path(storage.path())
            .with_restrict_to_configured_peers(true);
        assert!(matches!(
            runtime.start(mainnet.clone()).await,
            Err(PlatformWalletError::InvalidParameter(_))
        ));
        assert!(matches!(
            runtime
                .start_and_spawn(mainnet, || panic!("publish must not run"))
                .await,
            Err(PlatformWalletError::InvalidParameter(_))
        ));

        // Restricted peers all with port 0.
        let mut config = offline_config(&storage);
        config.peers = vec![
            "192.0.2.1:0".parse().unwrap(),
            "[2001:db8::1]:0".parse().unwrap(),
        ];
        assert!(matches!(
            runtime.start(config.clone()).await,
            Err(PlatformWalletError::InvalidParameter(ref m)) if m.contains("port 0")
        ));
        assert!(matches!(
            runtime.start_and_spawn(config.clone(), || panic!("publish must not run")).await,
            Err(PlatformWalletError::InvalidParameter(ref m)) if m.contains("port 0")
        ));
        assert!(!runtime.is_started() && std::fs::read_dir(storage.path()).unwrap().count() == 0);

        config.restrict_to_configured_peers = false;
        assert!(runtime.ensure_startable(&config).await.is_ok());
        config.restrict_to_configured_peers = true;
        config.peers.push("192.0.2.2:19999".parse().unwrap());
        assert!(runtime.ensure_startable(&config).await.is_ok());

        // Owner released before lock opens no store.
        runtime.release_owner();
        let published = runtime
            .start_and_spawn(offline_config(&storage), || panic!("publish must not run"))
            .await
            .unwrap();
        assert!(
            !published
                && !runtime.is_started()
                && std::fs::read_dir(storage.path()).unwrap().count() == 0
        );

        // Owner released at publication stops the newly built client.
        let runtime2 = Arc::new(unstarted_runtime());
        assert!(!runtime2.owner_released());
        let owner = Arc::clone(&runtime2);
        let published = runtime2
            .start_and_spawn(offline_config(&storage), move || {
                owner.release_owner();
                !owner.owner_released()
            })
            .await
            .unwrap();
        assert!(!published && !runtime2.is_started());
        runtime2.start(offline_config(&storage)).await.unwrap();
        runtime2.stop().await.unwrap();
    }

    #[tokio::test]
    async fn should_refuse_a_start_on_a_running_client_before_reading_the_wallet_manager() {
        let (runtime, _storage) = offline_runtime().await;
        let held = runtime.wallet_manager.write().await;

        let refused = tokio::time::timeout(
            Duration::from_secs(5),
            runtime.start(ClientConfig::mainnet()),
        )
        .await;
        drop(held);
        assert!(matches!(
            refused,
            Ok(Err(PlatformWalletError::SpvAlreadyRunning))
        ));
        runtime.stop().await.unwrap();
    }

    #[tokio::test]
    async fn should_run_the_real_startup_and_stop_a_running_client() {
        let (runtime, storage) = offline_runtime().await;
        assert!(!runtime.is_running());

        run_offline(&runtime).await;
        assert!(runtime.is_started());
        assert!(runtime.is_running());
        assert!(runtime.sync_progress().await.is_some());

        runtime.stop().await.unwrap();
        assert!(!runtime.is_started());
        assert!(!runtime.is_running());
        runtime.start(offline_config(&storage)).await.unwrap();
        runtime.stop().await.unwrap();
    }

    #[tokio::test]
    async fn should_not_report_running_after_upstream_background_sync_fails() {
        struct ErrorObserver {
            runtime: Weak<SpvRuntime>,
            report: Mutex<Option<tokio::sync::oneshot::Sender<(String, bool)>>>,
        }

        impl EventHandler for ErrorObserver {
            fn on_error(&self, error: &str) {
                if let Some(report) = self.report.lock().unwrap().take() {
                    let running = self.runtime.upgrade().is_some_and(|spv| spv.is_running());
                    let _ = report.send((error.to_owned(), running));
                }
            }
        }
        impl PlatformEventHandler for ErrorObserver {}

        let (runtime, storage) = offline_runtime().await;
        let (sender, error) = tokio::sync::oneshot::channel();
        runtime.event_manager.add_handler(Arc::new(ErrorObserver {
            runtime: Arc::downgrade(&runtime),
            report: Mutex::new(Some(sender)),
        }));
        run_offline(&runtime).await;
        assert!(runtime.is_running());

        *runtime.wallet_manager.write().await = WalletManager::new(Network::Testnet);
        let (error, running_in_callback) = tokio::time::timeout(Duration::from_secs(5), error)
            .await
            .unwrap()
            .unwrap();
        assert!(!running_in_callback);
        assert!(error.contains("WalletEvent monitor channel closed unexpectedly"));

        assert!(runtime.is_started());
        for _ in 0..1000 {
            assert!(!runtime.is_running());
            tokio::task::yield_now().await;
        }
        runtime.stop().await.unwrap();
        assert!(!runtime.is_started());
        assert!(!runtime.is_running());
        runtime.start(offline_config(&storage)).await.unwrap();
        run_offline(&runtime).await;
        assert!(runtime.is_running());
        runtime.stop().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn should_keep_timed_out_upstream_stop_alive_until_retry_joins_it() {
        let (runtime, storage) = offline_runtime().await;
        let (release, pending) = tokio::sync::oneshot::channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let completed = Arc::clone(&stopped);
        let result = runtime
            .stop_with(move |client| async move {
                let _ = pending.await;
                client.stop().await;
                completed.store(true, Ordering::SeqCst);
            })
            .await;
        assert!(is_retryable(&result));
        assert!(is_retryable(&runtime.start(ClientConfig::testnet()).await));
        assert!(is_retryable(&runtime.clear_storage().await));
        assert!(is_retryable(&runtime.stop().await));
        release.send(()).unwrap();
        runtime.stop().await.unwrap();
        assert!(stopped.load(Ordering::SeqCst));
        runtime.start(offline_config(&storage)).await.unwrap();
        runtime.stop().await.unwrap();
        runtime.stop().await.unwrap();
    }

    #[tokio::test]
    async fn should_keep_upstream_stop_alive_when_its_caller_is_cancelled() {
        let (runtime, _storage) = offline_runtime().await;
        let (entered, started) = tokio::sync::oneshot::channel();
        let (release, pending) = tokio::sync::oneshot::channel();
        let stopping = {
            let runtime = Arc::clone(&runtime);
            tokio::spawn(async move {
                runtime
                    .stop_with(move |client| async move {
                        entered.send(()).unwrap();
                        let _ = pending.await;
                        client.stop().await;
                    })
                    .await
            })
        };
        started.await.unwrap();
        stopping.abort();
        let _ = stopping.await;
        assert!(is_retryable(&runtime.start(ClientConfig::testnet()).await));
        assert!(
            tokio::time::timeout(Duration::from_millis(10), runtime.stop())
                .await
                .is_err()
        );
        release.send(()).unwrap();
        runtime.stop().await.unwrap();
    }

    #[tokio::test]
    async fn should_leave_spv_stopped_and_restartable_after_clearing_a_running_client() {
        let (runtime, storage) = offline_runtime().await;
        runtime.finish_startup(Ok(())).await.unwrap();
        *runtime.task.lock().unwrap() = Some(tokio::spawn(async {}));

        runtime.clear_storage().await.unwrap();
        assert!(!runtime.is_started());
        runtime.start(offline_config(&storage)).await.unwrap();
        runtime.stop().await.unwrap();
    }

    #[tokio::test]
    async fn should_drop_the_persisted_chain_when_clearing_a_running_client() {
        let storage = tempfile::tempdir().unwrap();
        let starting_at = |height| {
            let mut config = offline_config(&storage);
            config.start_from_height = Some(height);
            config
        };
        let genesis = genesis_block(Network::Testnet).header;

        let runtime = Arc::new(unstarted_runtime());
        runtime.start(starting_at(u32::MAX)).await.unwrap();
        run_offline(&runtime).await;
        let checkpoint_time = runtime.tip_block_time().await;
        assert!(checkpoint_time.is_some_and(|time| time > genesis.time));
        assert_eq!(runtime.header_hash_at(0).await, HeaderLookup::Absent);
        runtime.stop().await.unwrap();

        runtime.start(starting_at(0)).await.unwrap();
        assert_eq!(runtime.tip_block_time().await, checkpoint_time);
        run_offline(&runtime).await;
        assert!(runtime.is_running());
        runtime.clear_storage().await.unwrap();
        assert!(!runtime.is_started());
        assert!(!runtime.is_running());

        runtime.start(starting_at(0)).await.unwrap();
        assert_eq!(runtime.tip_block_time().await, Some(genesis.time));
        assert_eq!(
            runtime.header_hash_at(0).await,
            HeaderLookup::Found(genesis.block_hash())
        );
        assert_eq!(runtime.header_hash_at(1).await, HeaderLookup::Absent);
        runtime.stop().await.unwrap();
    }

    #[tokio::test]
    async fn should_keep_teardown_tracked_when_a_clear_storage_caller_is_cancelled() {
        let (runtime, storage) = offline_runtime().await;
        let (entered, started) = tokio::sync::oneshot::channel();
        let (release, pending) = tokio::sync::oneshot::channel();
        let clearing = {
            let runtime = Arc::clone(&runtime);
            tokio::spawn(async move {
                runtime
                    .clear_storage_with(move |client| async move {
                        entered.send(()).unwrap();
                        let _ = pending.await;
                        client.stop().await;
                    })
                    .await
            })
        };
        started.await.unwrap();
        clearing.abort();
        let _ = clearing.await;
        assert!(is_retryable(&runtime.start(ClientConfig::testnet()).await));
        assert!(
            tokio::time::timeout(Duration::from_millis(10), runtime.clear_storage())
                .await
                .is_err()
        );
        release.send(()).unwrap();
        runtime.clear_storage().await.unwrap();
        runtime.start(offline_config(&storage)).await.unwrap();
        runtime.stop().await.unwrap();
    }

    #[tokio::test]
    async fn should_wait_for_startup_before_stopping_its_client() {
        let (runtime, _storage) = offline_runtime().await;
        let (release, pending) = tokio::sync::oneshot::channel();
        let startup_done = Arc::new(AtomicBool::new(false));
        let completed = Arc::clone(&startup_done);
        *runtime.task.lock().unwrap() = Some(tokio::spawn(async move {
            let _ = pending.await;
            completed.store(true, Ordering::SeqCst);
        }));
        assert!(runtime.is_running());
        let stopping = {
            let runtime = Arc::clone(&runtime);
            tokio::spawn(async move {
                runtime
                    .stop_with(move |client| async move {
                        assert!(startup_done.load(Ordering::SeqCst));
                        client.stop().await;
                    })
                    .await
            })
        };
        wait_until("stop to take task", || {
            runtime.task.lock().unwrap().is_none()
        })
        .await;
        assert!(!stopping.is_finished());
        runtime.spawn_run_loop();
        assert!(runtime.task.lock().unwrap().is_none());
        release.send(()).unwrap();
        stopping.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn should_clean_up_failed_startup_and_allow_restart_after_stop() {
        let (runtime, storage) = offline_runtime().await;
        let startup = {
            let runtime = Arc::clone(&runtime);
            tokio::spawn(async move {
                let failure = PlatformWalletError::SpvError("mock startup failure".into());
                assert!(runtime.finish_startup(Err(failure)).await.is_err());
            })
        };
        *runtime.task.lock().unwrap() = Some(startup);
        wait_until("failed startup cleanup", || {
            runtime
                .task
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|task| task.is_finished())
        })
        .await;

        assert!(!runtime.is_started());
        assert!(is_retryable(&runtime.start(offline_config(&storage)).await));
        runtime.stop().await.unwrap();
        runtime.start(offline_config(&storage)).await.unwrap();
        runtime.stop().await.unwrap();
    }

    #[tokio::test]
    async fn should_never_report_clean_after_a_startup_task_panics() {
        let runtime = Arc::new(unstarted_runtime());
        *runtime.task.lock().unwrap() = Some(tokio::spawn(async { panic!("mock startup panic") }));
        assert!(needs_restart(&runtime.stop().await));
        assert!(needs_restart(&runtime.stop().await));
        assert!(needs_restart(&runtime.start(ClientConfig::testnet()).await));
        assert!(needs_restart(&runtime.clear_storage().await));
        runtime.spawn_run_loop();
        assert!(runtime.task.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn should_preserve_ownership_when_cancelled_while_waiting_for_client_access() {
        let (runtime, _storage) = offline_runtime().await;
        let guard = runtime.client.read().await;
        let stopping = spawn_stop(&runtime);
        wait_until("stop to take shutdown lock", || {
            runtime.shutdown.try_lock().is_err()
        })
        .await;
        stopping.abort();
        let _ = stopping.await;
        assert!(guard.is_some());
        drop(guard);
        runtime.stop().await.unwrap();
        assert!(!runtime.is_started());
    }

    #[tokio::test]
    async fn should_keep_teardown_panics_non_clean_on_every_retry() {
        let (runtime, _storage) = offline_runtime().await;
        let failed = runtime
            .stop_with(|_client| async { panic!("mock teardown panic") })
            .await;
        assert!(needs_restart(&failed));
        assert!(needs_restart(&runtime.stop().await));
        assert!(needs_restart(&runtime.start(ClientConfig::testnet()).await));
        assert!(needs_restart(&runtime.clear_storage().await));
    }

    #[tokio::test]
    async fn should_keep_lifecycle_usable_after_the_task_mutex_is_poisoned() {
        let runtime = Arc::new(unstarted_runtime());
        let poisoner = Arc::clone(&runtime);
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.task.lock().unwrap();
            panic!("mock panic while holding the task mutex");
        })
        .join();
        assert!(runtime.task.is_poisoned());

        runtime.spawn_run_loop();
        runtime.stop().await.unwrap();
        assert!(runtime.ensure_no_live_run_loop().is_ok());
    }

    #[tokio::test]
    async fn unstarted_runtime_rejects_broadcast_and_gated_reads() {
        let runtime = unstarted_runtime();
        assert!(matches!(
            runtime
                .broadcast_transaction_and_wait(&dummy_tx(), None)
                .await,
            Err(BroadcastError::Rejected { .. })
        ));
        assert_eq!(
            runtime
                .while_following_the_chain(async { Some("a list restored from disk") })
                .await,
            None
        );
        assert_eq!(runtime.current_masternode_list_summaries().await, None);
        assert!(matches!(
            runtime.current_masternode_list().await,
            Err(PlatformWalletError::MasternodeListUnavailable)
        ));
    }

    #[test]
    fn classify_spv_send_error_maps_not_connected_and_other_errors() {
        assert!(matches!(
            classify_spv_send_error(SpvError::Network(NetworkError::NotConnected)),
            BroadcastError::Rejected { .. }
        ));
        for error in [
            SpvError::Network(NetworkError::Timeout),
            SpvError::Network(NetworkError::PeerDisconnected),
            SpvError::Config("bad config".to_string()),
        ] {
            assert!(matches!(
                classify_spv_send_error(error),
                BroadcastError::MaybeSent { .. }
            ));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn readiness_is_not_reached_while_unstarted_and_extreme_budget_does_not_panic() {
        let runtime = unstarted_runtime();
        assert!(!runtime.wait_until_ready(Duration::from_secs(30)).await);
        let outcome = tokio::time::timeout(
            Duration::from_secs(1),
            runtime.wait_until_ready(Duration::MAX),
        )
        .await;
        assert!(outcome.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn readiness_wakes_immediately_on_peer_or_start_without_polling() {
        // Started client wakes on first peer (both direct and parked).
        let (runtime, _storage) = offline_runtime().await;
        assert!(runtime.is_started() && !runtime.wait_until_ready(Duration::from_secs(30)).await);
        let waiter = parked_readiness_wait(&runtime).await;
        let parked_at = tokio::time::Instant::now();
        runtime.peer_tracker.on_network_event(&one_peer_connected());
        assert!(waiter.await.unwrap() && parked_at.elapsed() == Duration::ZERO);
        assert!(runtime.wait_until_ready(Duration::from_secs(30)).await);
        runtime.stop().await.unwrap();

        // Peer-connected unstarted runtime does not busy-poll and wakes on start.
        let runtime2 = Arc::new(unstarted_runtime());
        runtime2
            .peer_tracker
            .on_network_event(&one_peer_connected());
        let polls = AtomicUsize::new(0);
        let mut wait = pin!(runtime2.wait_until_ready(Duration::from_secs(30)));
        let ready = std::future::poll_fn(|cx| {
            polls.fetch_add(1, Ordering::Relaxed);
            wait.as_mut().poll(cx)
        })
        .await;
        assert!(!ready && polls.into_inner() <= 2);

        let waiter = parked_readiness_wait(&runtime2).await;
        let parked_at = tokio::time::Instant::now();
        let storage = tempfile::tempdir().unwrap();
        runtime2.start(offline_config(&storage)).await.unwrap();
        assert!(waiter.await.unwrap() && parked_at.elapsed() == Duration::ZERO);
        runtime2.stop().await.unwrap();
    }

    #[test]
    fn quorum_hash_reversed_to_internal_order_before_lookup() {
        let display_bytes: [u8; 32] = std::array::from_fn(|i| (i as u8) + 1);
        let mut internal_bytes = display_bytes;
        internal_bytes.reverse();

        let pubkey = [0xABu8; 48];
        let quorums = BTreeMap::from([(QuorumHash::from_byte_array(internal_bytes), pubkey)]);

        assert_eq!(
            quorums.get(&quorum_lookup_key(display_bytes)),
            Some(&pubkey)
        );
        assert_eq!(
            quorums.get(&QuorumHash::from_byte_array(display_bytes)),
            None
        );
    }
}
