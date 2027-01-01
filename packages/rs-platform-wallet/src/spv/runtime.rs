//! SPV client runtime — manages the DashSpvClient lifecycle.

use crate::WalletResult;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;

use arc_swap::ArcSwap;
use futures::executor::block_on;
use tokio::sync::{Notify, RwLock};
use tokio::task::{JoinError, JoinHandle};

use dashcore::blockdata::transaction::special_transaction::coinbase::CoinbasePayload;
use dashcore::sml::llmq_entry_verification::LLMQEntryVerificationStatus;
use dashcore::sml::llmq_type::network::NetworkLLMQExt;
use dashcore::sml::llmq_type::LLMQType;
use dashcore::sml::masternode_list::MasternodeList;
use dashcore::sml::masternode_list_entry::MasternodeListEntry;
use dashcore::{Network, PubkeyHash, QuorumHash, Transaction};

use dash_spv::error::{MasternodeListResult, SpvError};
use dash_spv::network::PeerNetworkManager;
use dash_spv::{
    BroadcastResult, ClientConfig, DashSpvClient, EventHandler, MasternodeListNotCurrentError,
    SyncProgress,
};

use key_wallet_manager::{WalletId, WalletManager};

use crate::broadcaster::BroadcastError;
use crate::error::PlatformWalletError;
use crate::events::PlatformEventManager;
use crate::masternode::list::{CurrentMasternodeList, MasternodeListQuery, MasternodeListSummary};
use crate::spv::peers::{classify_peers, PeerTracker, SpvPeerInfo};
use crate::spv::scan_check::{SavedScan, ScanCheckFile, ScanCheckRecord};
use crate::wallet::asset_lock::sync::locate::HeaderLookup;
use crate::wallet::platform_wallet::{PlatformWallet, PlatformWalletInfo};

type SpvClient = DashSpvClient<WalletManager<PlatformWalletInfo>, PeerNetworkManager>;

/// The wallets a manager has published, as the manager shares them with its workers.
type PublishedWallets = ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>;

fn quorum_lookup_key(display_order: [u8; 32]) -> QuorumHash {
    let mut internal_order = display_order;
    internal_order.reverse();
    QuorumHash::from_byte_array(internal_order)
}

/// How far below its newest masternode list dash-spv can still find the key of a Platform quorum,
/// in Core blocks: about five days of them on mainnet.
///
/// dash-spv does not export the window it keeps lists for (`retention_window` in its
/// `sml_engine`). On every network that window is at least this one: the four active windows it
/// walks back from a height, and one more for a height below the newest list.
pub(crate) fn platform_quorum_key_window(network: Network) -> u32 {
    network.platform_type().active_window() * 5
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

/// A quorum lookup, and the list check it was made under, on one client.
#[cfg(feature = "spv-context")]
#[derive(Debug)]
pub(crate) struct CheckedQuorumKey {
    pub(crate) tip_is_stale: bool,
    pub(crate) key: WalletResult<[u8; 48]>,
}

fn parse_llmq_type(quorum_type: u32) -> WalletResult<LLMQType> {
    match u8::try_from(quorum_type).map(LLMQType::from) {
        Ok(LLMQType::LlmqtypeUnknown(_)) | Err(_) => Err(PlatformWalletError::InvalidParameter(
            format!("quorum type {quorum_type} is not an LLMQ type"),
        )),
        Ok(llmq_type) => Ok(llmq_type),
    }
}

async fn held_quorum(
    client: &SpvClient,
    llmq_type: LLMQType,
    quorum_hash: [u8; 32],
    height: u32,
) -> WalletResult<SpvQuorumPublicKey> {
    let qh = quorum_lookup_key(quorum_hash);

    let quorum = client
        .get_quorum_at_height(height, llmq_type, qh)
        .await
        .map_err(|error| match error {
            SpvError::QuorumHistoryNotCovered(height) => {
                PlatformWalletError::QuorumHistoryNotCovered(height)
            }
            other => PlatformWalletError::SpvError(other.to_string()),
        })?;

    Ok(SpvQuorumPublicKey {
        public_key: *quorum.quorum_entry.quorum_public_key.as_ref(),
        status: quorum.verified,
    })
}

async fn verified_quorum_key(
    client: &SpvClient,
    llmq_type: LLMQType,
    quorum_hash: [u8; 32],
    height: u32,
) -> WalletResult<[u8; 48]> {
    let quorum = held_quorum(client, llmq_type, quorum_hash, height).await?;
    let quorum_type = u32::from(u8::from(llmq_type));
    match quorum.status {
        LLMQEntryVerificationStatus::Verified => Ok(quorum.public_key),
        LLMQEntryVerificationStatus::Invalid(error) => Err(PlatformWalletError::SpvError(format!(
            "quorum {quorum_type}:{} is invalid: {error}",
            hex::encode(quorum_hash)
        ))),
        status => Err(PlatformWalletError::QuorumNotVerified {
            quorum_type,
            quorum_hash,
            status,
        }),
    }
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
    /// The published wallets of the manager that owns this runtime, whose saved scan heights
    /// [`check_saved_scan_heights`](Self::check_saved_scan_heights) checks. Unset for a runtime
    /// built without a manager, which then checks nothing. Weak: each wallet holds this runtime
    /// through its broadcaster, so a strong reference would keep the wallets, their persister
    /// and the host's callbacks alive after the manager is gone.
    published_wallets: OnceLock<Weak<PublishedWallets>>,
    /// The scan check record of the started client's storage, for
    /// [`check_saved_scan_heights`](Self::check_saved_scan_heights). `None` while no client is
    /// started. Held by one check at a time: each adds the wallets it judged to the record.
    scan_check: tokio::sync::Mutex<Option<ScanCheck>>,
}

/// The scan check record of the started client's storage, with what is needed to judge by it.
struct ScanCheck {
    /// The height no scan goes below, whatever a wallet's birth height.
    sync_floor: u32,
    file: ScanCheckFile,
    record: ScanCheckRecord,
}

fn classify_spv_send_error(error: dash_spv::error::SpvError) -> BroadcastError {
    use dash_spv::error::NetworkError;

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
            published_wallets: OnceLock::new(),
            scan_check: tokio::sync::Mutex::new(None),
        }
    }

    /// The runtime checking the saved scan heights of `wallets`, the wallets its manager has
    /// published. The manager keeps `wallets` alive; the runtime holds it weakly. See
    /// [`check_saved_scan_heights`](Self::check_saved_scan_heights).
    pub(crate) fn checking_scan_heights_of(self, wallets: &Arc<PublishedWallets>) -> Self {
        let _ = self.published_wallets.set(Arc::downgrade(wallets));
        self
    }

    /// Start SPV sync.
    ///
    /// Fails with [`PlatformWalletError::InvalidParameter`] for a `config`
    /// whose network is not the wallet manager's.
    pub async fn start(&self, config: ClientConfig) -> WalletResult<()> {
        self.ensure_startable(&config).await?;
        let shutdown = self.shutdown.lock().await;
        self.start_locked(config, &shutdown).await?;
        // Under the lock, as in `start_and_spawn`.
        self.check_saved_scan_heights().await;
        Ok(())
    }

    async fn ensure_startable(&self, config: &ClientConfig) -> WalletResult<()> {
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
    ///
    /// An owned client's saved scan heights are then checked, which stores through the persister
    /// and can take a while. An owner released meanwhile ends the start the same way.
    pub async fn start_and_spawn<F>(
        self: &Arc<Self>,
        config: ClientConfig,
        publish: F,
    ) -> WalletResult<bool>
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
            self.stop_orphaned_client(&mut shutdown).await;
            return Ok(false);
        }

        // Still under the lock, and only for a client that has an owner: a stop, and with it the
        // owner's teardown, waits until whatever this stores is stored. Before the run loop, so
        // the scan starts from the rewound heights.
        self.check_saved_scan_heights().await;
        // The check waits on the host's store, and the owner may have gone meanwhile.
        if self.owner_released() {
            self.stop_orphaned_client(&mut shutdown).await;
            return Ok(false);
        }
        self.spawn_run_loop_locked();
        Ok(true)
    }

    /// Stop the client a start built for an owner that was destroyed during the start. A stop
    /// that does not complete is logged, not returned: the caller has no owner left to retry it
    /// through.
    async fn stop_orphaned_client(&self, shutdown: &mut Shutdown) {
        if let Err(error) = self
            .stop_locked(shutdown, |client| async move { client.stop().await })
            .await
        {
            tracing::warn!(
                %error,
                "orphaned SPV client stop failed: its owner was destroyed during the start"
            );
        }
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

    async fn start_locked(&self, config: ClientConfig, shutdown: &Shutdown) -> WalletResult<()> {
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

        // Before the run loop exists, and so before it can replace the filters.
        let mut scan_check = self.scan_check.lock().await;
        *scan_check = self
            .scan_check_record(&spv_client, &retained_config)
            .await
            .map(|(file, record)| ScanCheck {
                sync_floor: retained_config.sync_floor(),
                file,
                record,
            });
        drop(scan_check);

        let mut client = self.client.write().await;
        *client = Some(spv_client);
        *self.last_config.write().await = Some(retained_config);
        self.run_sessions.fetch_add(1, Ordering::Relaxed);
        drop(client);
        self.readiness_changed.notify_waiters();

        Ok(())
    }

    /// The scan check record of `client`'s storage. A storage this version has not started a
    /// client on gets its record here, from the filters it holds now. `None` for a runtime that
    /// checks no wallets, and for a storage path with no place beside it for the record.
    ///
    /// Also `None`, with the file left as it is, when the record cannot be read or a new one
    /// cannot be written. The record is the only place the height the filters began at is kept,
    /// and the filters may have been replaced since: judging by them now could pass a wallet as
    /// whole that the record would have rewound. Nothing is checked in this run, and the next
    /// start reads the record again.
    async fn scan_check_record(
        &self,
        client: &SpvClient,
        config: &ClientConfig,
    ) -> Option<(ScanCheckFile, ScanCheckRecord)> {
        self.published_wallets.get()?;
        let file = ScanCheckFile::beside(&config.storage_path)?;
        match file.load().await {
            Ok(Some(record)) => return Some((file, record)),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(
                    %error,
                    "the scan check record could not be read; no saved scan height is checked \
                     until it can"
                );
                return None;
            }
        }
        let record = ScanCheckRecord {
            filters_start: client.stored_filters_start_height().await,
            ..ScanCheckRecord::default()
        };
        if let Err(error) = file.store(&record).await {
            tracing::warn!(
                %error,
                "the scan check record could not be written; no saved scan height is checked \
                 until it can"
            );
            return None;
        }
        Some((file, record))
    }

    /// Rewind the Core scan of every published wallet that is saved as scanned over blocks no
    /// filter scan reached, once per wallet. `scan_check` explains what is judged, by what, and
    /// why only once.
    ///
    /// Runs when a client has started and when a wallet has been published, whichever comes last
    /// for the wallet. A start runs it under the shutdown lock, before the run loop, so a stop
    /// waits for what it stores; a load or a registration runs it as one of its own steps. A
    /// client that is already scanning takes a rewind up on its next filter tick. While no client
    /// is started there is no record to judge by, and nothing is done: a stop ends the checks,
    /// after waiting for one that is running.
    ///
    /// Only the Core scan is rewound, as [`resync_wallet`] does for that part: transactions,
    /// coins, keys, contacts and pending payments stay, and the scan matches the blocks again.
    /// The rewound height is on disk before the scan is rewound in memory and before the wallet
    /// is recorded as checked, and a rewound wallet no longer looks skipped, so a process that
    /// ends between the steps rewinds nothing twice. A wallet whose rewind could not be stored
    /// keeps its scan height, is not recorded, and is checked again. No scan is rewound while
    /// the record cannot be written.
    ///
    /// Never fails: a wallet that cannot be checked now is checked at the next start.
    ///
    /// [`resync_wallet`]: crate::manager::PlatformWalletManager::resync_wallet
    pub(crate) async fn check_saved_scan_heights(&self) {
        let Some(published) = self.published_wallets.get().and_then(Weak::upgrade) else {
            return;
        };
        let mut scan_check = self.scan_check.lock().await;
        let Some(scan_check) = scan_check.as_mut() else {
            return;
        };
        let filters_start = scan_check.record.filters_start;
        // No filter was stored before this version scanned: there is nothing to judge by, ever.
        if filters_start.is_none() {
            return;
        }
        let mut newly_checked = false;
        let mut record_is_writable = false;
        for (wallet_id, wallet) in published.load_full().iter() {
            if scan_check.record.checked.contains(wallet_id) {
                continue;
            }
            let verdict = match wallet
                .saved_scan(filters_start, scan_check.sync_floor)
                .await
            {
                Ok(SavedScan::Skipped) => {
                    // A wallet is rewound only once it can be listed. Unlisted, it would be
                    // rewound again at a later start, when its scan is back within the filters.
                    if !record_is_writable {
                        if let Err(error) = scan_check.file.store(&scan_check.record).await {
                            tracing::warn!(
                                %error,
                                "the scan check record cannot be written; no Core scan is \
                                 rewound until it can"
                            );
                            break;
                        }
                        record_is_writable = true;
                    }
                    wallet
                        .rewind_core_scan_if_blocks_were_skipped(
                            filters_start,
                            scan_check.sync_floor,
                        )
                        .await
                }
                judged => judged,
            };
            match verdict {
                Ok(verdict @ (SavedScan::Whole | SavedScan::Skipped)) => {
                    if verdict == SavedScan::Skipped {
                        tracing::warn!(
                            wallet_id = %hex::encode(wallet_id),
                            ?filters_start,
                            "the wallet was saved as scanned, but the stored filters began \
                             above its birth height; its Core scan starts over from there"
                        );
                    }
                    scan_check.record.checked.insert(*wallet_id);
                    newly_checked = true;
                }
                // Not recorded: a start with a lower sync floor judges it again.
                Ok(SavedScan::SkippedBelowSyncFloor) => {}
                Err(error) => tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    %error,
                    "the wallet's saved scan height could not be checked; it is checked again \
                     at the next SPV start or wallet load"
                ),
            }
        }
        if newly_checked {
            if let Err(error) = scan_check.file.store(&scan_check.record).await {
                tracing::warn!(
                    %error,
                    "the scan check record could not be written; its wallets are checked again \
                     at the next SPV start"
                );
            }
        }
    }

    /// Identifies the current run of the client: it changes on every successful
    /// [`start`](Self::start), so two reads that return the same value saw no stop and restart
    /// between them, however quickly a host cycled the client. 0 before the first start.
    pub fn run_session(&self) -> u64 {
        self.run_sessions.load(Ordering::Relaxed)
    }

    fn ensure_no_live_run_loop(&self) -> WalletResult<()> {
        let shutdown = self.shutdown.try_lock().map_err(|_| {
            PlatformWalletError::SpvError(
                "an SPV start or stop is still in progress; wait for it before starting SPV"
                    .to_string(),
            )
        })?;
        self.ensure_joined(&shutdown)
    }

    fn ensure_joined(&self, shutdown: &Shutdown) -> WalletResult<()> {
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

    /// Check whether dash-spv's newest masternode list is current without copying it.
    pub async fn check_masternode_list(&self) -> MasternodeListResult<()> {
        let client_guard = self.client.read().await;
        let client = client_guard
            .as_ref()
            .ok_or(MasternodeListNotCurrentError::NotRunning)?;
        client.check_masternode_list().await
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

    /// Check the list and read the key from one client while a stop waits.
    /// Only a stale tip permits a lookup after the check refuses, so the
    /// provider can decide whether to use keys already held.
    #[cfg(feature = "spv-context")]
    pub(crate) async fn checked_quorum_public_key(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        height: u32,
    ) -> Result<CheckedQuorumKey, MasternodeListNotCurrentError> {
        self.checked_quorum_public_key_with(
            quorum_type,
            quorum_hash,
            height,
            async |client: &SpvClient| client.check_masternode_list().await,
        )
        .await
    }

    #[cfg(feature = "spv-context")]
    async fn checked_quorum_public_key_with<F>(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        height: u32,
        check: F,
    ) -> Result<CheckedQuorumKey, MasternodeListNotCurrentError>
    where
        F: AsyncFnOnce(&SpvClient) -> MasternodeListResult<()>,
    {
        let client_guard = self.client.read().await;
        let client = client_guard
            .as_ref()
            .ok_or(MasternodeListNotCurrentError::NotRunning)?;
        let tip_is_stale = match check(client).await {
            Ok(()) => false,
            Err(MasternodeListNotCurrentError::TipStale { .. }) => true,
            Err(reason) => return Err(reason),
        };
        // A queued stop blocks new readers, so re-entering the runtime's
        // client lock while holding this guard would deadlock.
        let mut key = match parse_llmq_type(quorum_type) {
            Ok(kind) => verified_quorum_key(client, kind, quorum_hash, height).await,
            Err(error) => Err(error),
        };
        // Sync can fail after the check. Only the client that answered can
        // tell us whether its miss still counts.
        if let Err(error) = &key {
            if !client.is_running() {
                tracing::debug!(
                    quorum_type,
                    height,
                    %error,
                    "SPV client stopped after a failed quorum lookup"
                );
                key = Err(MasternodeListNotCurrentError::NotRunning.into());
            }
        }
        Ok(CheckedQuorumKey { tip_is_stale, key })
    }

    /// Look up the public key of a quorum dash-spv verified, for Platform
    /// proof verification.
    pub async fn get_quorum_public_key(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        height: u32,
    ) -> WalletResult<[u8; 48]> {
        let llmq_type = parse_llmq_type(quorum_type)?;
        let client_guard = self.client.read().await;
        let client = client_guard.as_ref().ok_or(PlatformWalletError::SpvError(
            "SPV Client not started".to_string(),
        ))?;

        verified_quorum_key(client, llmq_type, quorum_hash, height).await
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
    ) -> WalletResult<SpvQuorumPublicKey> {
        let llmq_type = parse_llmq_type(quorum_type)?;
        let client_guard = self.client.read().await;
        let client = client_guard.as_ref().ok_or(PlatformWalletError::SpvError(
            "SPV Client not started".to_string(),
        ))?;

        held_quorum(client, llmq_type, quorum_hash, height).await
    }

    async fn run(&self) -> WalletResult<()> {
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

    async fn finish_startup(&self, result: WalletResult<()>) -> WalletResult<()> {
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
    pub async fn stop(&self) -> WalletResult<()> {
        self.stop_with(|client| async move { client.stop().await })
            .await
    }

    async fn stop_with<F, Fut>(&self, stop_client: F) -> WalletResult<()>
    where
        F: FnOnce(SpvClient) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let mut shutdown = self.shutdown.lock().await;
        self.stop_locked(&mut shutdown, stop_client).await
    }

    async fn stop_locked<F, Fut>(&self, shutdown: &mut Shutdown, stop_client: F) -> WalletResult<()>
    where
        F: FnOnce(SpvClient) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        // Waits for a check a wallet load or registration is running, and ends the checks until
        // the next start: a stopped client's storage may be cleared, or opened by another owner.
        *self.scan_check.lock().await = None;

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
    /// Returns `None` if SPV cannot supply a current list, so the caller reports Unknown
    /// and keeps any previously persisted status. Call outside the async runtime.
    pub fn masternode_validity_snapshot_blocking(
        &self,
    ) -> Option<std::collections::HashMap<[u8; 32], bool>> {
        let summaries = self.current_masternode_list_summaries_blocking().ok()?;
        Some(
            summaries
                .iter()
                .map(|summary| (summary.pro_tx_hash, summary.is_valid))
                .collect(),
        )
    }

    /// The proTxHashes of every masternode in the accepted local deterministic masternode list
    /// whose voting key hash matches `voting_key_id` (the 20-byte hash160 of a voting public key).
    ///
    /// Each proTxHash is returned in internal byte order — the same convention as
    /// [`Self::masternode_validity_snapshot_blocking`]. Fails with
    /// [`PlatformWalletError::MasternodeListUnavailable`] if SPV cannot supply a current list,
    /// including when the list lags too far behind the header tip or the tip time is out of
    /// range. An empty result means no entry on the accepted local list votes with the key.
    /// Call outside the async runtime.
    pub fn masternodes_by_voting_key_blocking(
        &self,
        voting_key_id: &PubkeyHash,
    ) -> WalletResult<Vec<[u8; 32]>> {
        self.current_masternode_list_summaries_blocking()
            .map(|summaries| masternodes_by_voting_key(&summaries, voting_key_id))
    }

    pub(crate) fn current_masternode_list_summaries_blocking(
        &self,
    ) -> WalletResult<Vec<MasternodeListSummary>> {
        block_on(self.current_masternode_list()).map(|list| list.summaries)
    }

    /// Read a list accepted by dash-spv's freshness checks, preserving any refusal reason.
    pub(crate) async fn read_current_list(&self) -> MasternodeListResult<MasternodeList> {
        let client_guard = self.client.read().await;
        let read = match client_guard.as_ref() {
            Some(client) => client.current_masternode_list().await,
            None => Err(MasternodeListNotCurrentError::NotRunning),
        };
        read.inspect_err(|reason| tracing::debug!(%reason, "masternode list refused"))
    }

    /// The list and its height when [`Self::check_masternode_list`] passes at read time.
    /// Otherwise returns [`PlatformWalletError::MasternodeListUnavailable`].
    pub async fn current_masternode_list(&self) -> WalletResult<CurrentMasternodeList> {
        Ok(CurrentMasternodeList::from_list(
            &self.read_current_list().await?,
        ))
    }

    /// The height of the newest list, `None` when it does not pass
    /// [`Self::check_masternode_list`] at read time.
    pub(crate) async fn current_masternode_list_height(&self) -> Option<u32> {
        let list = self.read_current_list().await.ok()?;
        Some(list.known_height)
    }

    pub(crate) async fn current_masternode_list_entries(
        &self,
    ) -> WalletResult<Vec<MasternodeListEntry>> {
        Ok(self
            .read_current_list()
            .await?
            .masternodes
            .values()
            .map(|qualified| qualified.masternode_list_entry.clone())
            .collect())
    }

    pub(crate) async fn latest_coinbase(&self) -> Option<CoinbasePayload> {
        let client_guard = self.client.read().await;
        client_guard.as_ref()?.latest_coinbase().await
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
    /// The wallets keep their scan heights. The next start anchors a new chain
    /// at the checkpoint at or below its `start_from_height`, or without one
    /// at or below the lowest birth height of the wallets raised to the
    /// network's HD-wallet sync floor (mainnet's HD activation height, 0 on
    /// the other networks). It syncs headers, filter headers and the
    /// masternode list again from there; no filter below the wallets' scan
    /// heights is scanned again. The scan check record beside the storage
    /// directory stays, so no wallet is judged by the filters stored next.
    pub async fn clear_storage(&self) -> WalletResult<()> {
        self.clear_storage_with(|client| async move { client.stop().await })
            .await
    }

    async fn clear_storage_with<F, Fut>(&self, stop_client: F) -> WalletResult<()>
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
    pub async fn update_config(&self, config: ClientConfig) -> WalletResult<()> {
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

fn masternodes_by_voting_key(
    summaries: &[MasternodeListSummary],
    voting_key_id: &PubkeyHash,
) -> Vec<[u8; 32]> {
    let query = MasternodeListQuery::VotingKeyId(voting_key_id.to_byte_array());
    summaries
        .iter()
        .filter(|summary| query.matches(summary))
        .map(|summary| summary.pro_tx_hash)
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

    use super::{masternodes_by_voting_key, MasternodeList, MasternodeListSummary};

    /// Asymmetric, so a reversed or truncated hash cannot pass for it.
    fn pro_tx_hash(seed: u8) -> [u8; 32] {
        std::array::from_fn(|i| if i == 0 { seed } else { i as u8 })
    }

    fn list_from(entries: Vec<(u8, [u8; 20])>) -> Vec<MasternodeListSummary> {
        let masternodes: dashcore::sml::masternode_list::MasternodeMap = entries
            .into_iter()
            .map(|(seed, voting_key_id)| {
                let pro_tx_hash = ProTxHash::from_byte_array(pro_tx_hash(seed));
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
        MasternodeListSummary::all_from_list(
            &MasternodeList::build(
                masternodes,
                std::collections::BTreeMap::new(),
                BlockHash::from_byte_array([0u8; 32]),
                0,
            )
            .build(),
        )
    }

    #[test]
    fn collects_every_masternode_sharing_a_voting_key() {
        let key_a = [0xAAu8; 20];
        let key_b = [0xBBu8; 20];
        let list = list_from(vec![(1, key_a), (2, key_b), (3, key_a)]);

        let mut matched = masternodes_by_voting_key(&list, &PubkeyHash::from_byte_array(key_a));
        matched.sort_by_key(|hash| hash[0]);
        assert_eq!(matched.len(), 2);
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

    /// Every byte of the key counts, in order: a near match differing only in
    /// its last byte and the reversed key are other keys. Matches come back as
    /// whole hashes, in the list's order.
    #[test]
    fn should_match_the_whole_voting_key_in_order_and_return_whole_hashes_in_list_order() {
        let key: [u8; 20] = std::array::from_fn(|i| i as u8 + 1);
        let mut near = key;
        near[19] ^= 0xFF;
        let mut reversed = key;
        reversed.reverse();
        let list = list_from(vec![(1, key), (2, near), (3, reversed), (4, key)]);
        assert_eq!(
            list.iter()
                .map(|summary| summary.pro_tx_hash)
                .collect::<Vec<_>>(),
            [1, 2, 3, 4].map(pro_tx_hash)
        );

        let matched = masternodes_by_voting_key(&list, &PubkeyHash::from_byte_array(key));

        assert_eq!(matched, vec![pro_tx_hash(1), pro_tx_hash(4)]);
    }

    #[test]
    fn returns_empty_when_no_masternode_uses_the_voting_key() {
        let list = list_from(vec![(1, [0xAAu8; 20]), (2, [0xBBu8; 20])]);

        let matched = masternodes_by_voting_key(&list, &PubkeyHash::from_byte_array([0xCCu8; 20]));
        assert!(matched.is_empty());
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
