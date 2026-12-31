//! Open wallets by alias, and the calls a host makes on them.
//!
//! This module marshals. Keys, note selection, fees, proofs, sync and persistence are
//! `platform-wallet`'s; here a host's strings become its types and its results become strings.
//! The call names follow EdgeApp/dash-shielded-native (MIT), which this crate started from.

use std::future::Future;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dash_sdk::sdk::{Address as SdkAddress, AddressList};
use dash_sdk::{Sdk, SdkBuilder};
use dashcore::{Address as CoreAddress, Network, ScriptBuf};
use dpp::address_funds::{OrchardAddress, PlatformAddress};
use dpp::shielded::memo::ShieldedMemo;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Mnemonic;
use platform_wallet::error::{
    proposal_confirmation_failure_payment_class, refused_before_submission_payment_class,
    PaymentDelivery, PlatformWalletError,
};
use platform_wallet::events::{EventHandler, PlatformEventHandler};
use platform_wallet::manager::shielded_sync::{ShieldedSyncPassSummary, WalletShieldedOutcome};
use platform_wallet::wallet::platform_wallet::PlatformWallet;
use platform_wallet::wallet::shielded::prover::CachedOrchardProver;
use platform_wallet::wallet::shielded::{
    shielded_memo_text, NetworkShieldedCoordinator, OrchardKeySet, ShieldedActivityEntry,
    ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection, ShieldedStore, SubwalletId,
};
use platform_wallet::PlatformWalletManager;
use platform_wallet_storage::{SqlitePersister, SqlitePersisterConfig};
use rs_sdk_trusted_context_provider::{get_quorum_base_url, TrustedHttpContextProvider};
use serde::Serialize;
use zeroize::Zeroizing;

use crate::registry::{Call, Closable, Owner, Registry};

/// Why a call failed. A spend also says whether the payment can still happen, which is the
/// wallet's own classification of its error and the one thing a host must not guess.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SessionError {
    /// The call failed. For a call that moves no value there is nothing more to say.
    #[error("{0}")]
    Failed(String),
    /// The spend failed and nothing was sent: the same spend may be tried again.
    ///
    /// `retryable` is the wallet's answer to whether trying again can work: the same call, or for
    /// a proposal, the same id.
    #[error("{reason}")]
    NotSent { reason: String, retryable: bool },
    /// The spend may have been sent and may still execute: wait for it to appear in the
    /// history, and do not send it a second time.
    #[error("{0}")]
    MaybeSent(String),
}

impl From<String> for SessionError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<&str> for SessionError {
    fn from(message: &str) -> Self {
        Self::Failed(message.to_string())
    }
}

pub type SessionResult<T> = Result<T, SessionError>;

/// `message` in the class `delivery` names.
pub fn delivery_error(
    (delivery, retryable): (PaymentDelivery, bool),
    message: String,
) -> SessionError {
    match delivery {
        PaymentDelivery::NotSent => SessionError::NotSent {
            reason: message,
            retryable,
        },
        PaymentDelivery::MaybeSent | PaymentDelivery::LockHeld(_) => {
            SessionError::MaybeSent(message)
        }
    }
}

/// A failed spend, in the class the wallet gives its error.
fn spend_error(what: &str, error: PlatformWalletError) -> SessionError {
    let message = format!("{what} failed: {error}");
    delivery_error((error.payment_delivery(), error.is_retryable()), message)
}

/// A spend refused before the wallet was asked for it: text that does not parse, or an alias that
/// is not open.
pub fn spend_refused(reason: impl ToString) -> SessionError {
    delivery_error(
        refused_before_submission_payment_class(),
        reason.to_string(),
    )
}

/// A confirmation of a proposal that did not reach the wallet.
pub fn confirmation_refused(reason: impl ToString) -> SessionError {
    delivery_error(
        proposal_confirmation_failure_payment_class(),
        reason.to_string(),
    )
}

type Manager = PlatformWalletManager<SqlitePersister>;

/// Quorum keys the trusted provider keeps, as the mobile SDKs set it.
const QUORUM_CACHE_SIZE: NonZeroUsize = match NonZeroUsize::new(100) {
    Some(size) => size,
    None => panic!("100 is not zero"),
};

/// How many history entries one poll returns, newest first.
const HISTORY_LIMIT: usize = 500;

/// How long a poll waits for the note store. A sync pass holds the store while it appends, and a
/// poll then answers with the balance and history it read last.
const STORE_WAIT: Duration = Duration::from_millis(250);

/// The prover is one process-wide key behind a unit handle.
static PROVER: CachedOrchardProver = CachedOrchardProver;

static DOCUMENT_DIR: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(|| Mutex::new(None));

static SESSIONS: LazyLock<Registry<Session, Workers>> = LazyLock::new(Registry::default);

/// One open wallet.
struct Session {
    network: Network,
    account: u32,
    workers: Workers,
    wallet: Arc<PlatformWallet>,
    coordinator: Arc<NetworkShieldedCoordinator>,
    /// The wallet's default shielded address, encoded once at open.
    address: String,
    events: Arc<SyncEvents>,
    /// The balance and history the last poll read from the note store.
    last_read: Mutex<StoreRead>,
}

/// What runs behind an open wallet, and has to stop before its files are free.
struct Workers {
    manager: Arc<Manager>,
}

impl From<Session> for Workers {
    fn from(session: Session) -> Self {
        session.workers
    }
}

impl Closable for Workers {
    async fn close(&self) -> Result<(), String> {
        let report = self.manager.shutdown().await;
        if !report.all_clean() {
            return Err(format!("the wallet did not shut down cleanly: {report:?}"));
        }
        Ok(())
    }
}

/// A lock whose value stays usable after a panic elsewhere: each holder replaces it whole.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A wallet's balance and history as one read of the note store found them.
#[derive(Clone, Default)]
struct StoreRead {
    balance: u64,
    transactions: Vec<Transaction>,
}

/// What the wallet's note sync reports while it runs, kept for the next [`poll`].
#[derive(Default)]
struct SyncEvents {
    /// The Platform height the scan last reported.
    height: AtomicU64,
    /// Commitments the pass under way has added to the local tree, and how many it will add.
    committed: AtomicU64,
    target: AtomicU64,
    /// Why the last pass failed, until a pass succeeds.
    error: Mutex<Option<String>>,
}

impl EventHandler for SyncEvents {}

impl PlatformEventHandler for SyncEvents {
    fn on_shielded_sync_completed(&self, summary: &ShieldedSyncPassSummary) {
        // A pass that ran for no wallet (another was under way) says nothing about this one.
        if summary.is_empty() {
            return;
        }
        let failure = summary
            .wallet_results
            .values()
            .find_map(|outcome| match outcome {
                WalletShieldedOutcome::Err(message) => Some(message.clone()),
                WalletShieldedOutcome::Ok(_) | WalletShieldedOutcome::Skipped => None,
            });
        *lock(&self.error) = failure;
    }

    fn on_shielded_sync_progress(&self, _cumulative_scanned: u64, block_height: u64) {
        if block_height > 0 {
            self.height.store(block_height, Ordering::Relaxed);
        }
    }

    fn on_shielded_tree_progress(&self, leaves_committed: u64, total_target: u64) {
        self.committed.store(leaves_committed, Ordering::Relaxed);
        self.target.store(total_target, Ordering::Relaxed);
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Addresses {
    pub shielded_address: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Transaction {
    pub txid: String,
    pub block_time_in_seconds: Option<i64>,
    pub mined_height: Option<i64>,
    pub direction: String,
    pub value: String,
    pub fee: Option<String>,
    pub to_address: Option<String>,
    pub memos: Vec<String>,
    pub status: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Poll {
    pub alias: String,
    pub status: String,
    pub scan_progress: f64,
    pub network_block_height: u32,
    pub available_credits: String,
    pub total_credits: String,
    pub transactions: Vec<Transaction>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalQuote {
    pub proposal_id: String,
    pub fee_credits: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Spend {
    pub txid: String,
    pub amount_credits: String,
    pub fee_credits: String,
    pub to_address: String,
}

/// A shielded transfer whose outcome is not known. What the wallet cannot read is `None`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnresolvedTransfer {
    pub account: u32,
    pub txid: String,
    pub to_address: Option<String>,
    pub amount_credits: Option<String>,
    pub fee_credits: Option<String>,
    pub started_at_seconds: Option<i64>,
}

/// What holds the wallet's shielded transfers.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferHold {
    pub transfers: Vec<UnresolvedTransfer>,
    pub unreadable: bool,
}

/// A network name as the host spells it: `mainnet`, `testnet` or `devnet:<name>`. There is no
/// `regtest`: quorum keys come from a quorum service, and a local network has none.
fn parse_network(name: &str) -> Result<(Network, Option<String>), String> {
    match name {
        "mainnet" => Ok((Network::Mainnet, None)),
        "testnet" => Ok((Network::Testnet, None)),
        other => match other.strip_prefix("devnet:") {
            Some(devnet) => {
                // Host names have no case and folders may: one spelling, so one devnet is one
                // folder. Which names are allowed is the quorum provider's rule.
                let devnet = devnet.to_ascii_lowercase();
                get_quorum_base_url(Network::Devnet, Some(&devnet)).map_err(|e| e.to_string())?;
                Ok((Network::Devnet, Some(devnet)))
            }
            None => Err(format!("unknown network {other:?}")),
        },
    }
}

/// The folder of the wallet `alias` on a network, `<base>/<network>/<folder of the alias>`. Each
/// devnet has its own: the stores record only that they are of a devnet, not of which.
fn wallet_directory(
    base: &Path,
    network: Network,
    devnet: Option<&str>,
    alias: &str,
) -> Result<PathBuf, String> {
    if alias.is_empty() {
        return Err("an alias must not be empty".into());
    }
    let network = match devnet {
        Some(devnet) => format!("devnet-{devnet}"),
        None => network.to_string(),
    };
    Ok(base.join(network).join(folder_name(alias)))
}

/// `alias` as a folder name that no other alias has, on every file system. Some take `Main` and
/// `main` for one name, such as the one under an iOS simulator, and some two spellings of an accented
/// letter, so two wallets would share their files. Small letters, digits, `-` and `_` stand for
/// themselves and every other byte is written as `%` and two hex digits.
fn folder_name(alias: &str) -> String {
    alias
        .bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' => char::from(byte).to_string(),
            _ => format!("%{byte:02x}"),
        })
        .collect()
}

/// The 64-byte seed of a mnemonic phrase, or of a seed already given as 128 hex digits.
fn seed_of(mnemonic_seed: &str) -> Result<Zeroizing<[u8; 64]>, String> {
    let trimmed = mnemonic_seed.trim();
    if trimmed.len() == 128 {
        let mut seed = Zeroizing::new([0u8; 64]);
        if hex::decode_to_slice(trimmed, &mut seed[..]).is_ok() {
            return Ok(seed);
        }
    }
    let mnemonic = Mnemonic::from_phrase(trimmed).map_err(|e| format!("invalid mnemonic: {e}"))?;
    Ok(mnemonic.to_seed(""))
}

/// Reads the number only. Which amounts can be sent is the wallet's to say.
fn parse_credits(amount_credits: &str) -> Result<u64, String> {
    amount_credits
        .parse()
        .map_err(|_| "amount must be a whole number of credits".to_string())
}

/// A shielded address for `network`, as its 43 raw bytes.
fn shielded_recipient(address: &str, network: Network) -> Result<[u8; 43], String> {
    let is_mainnet = PlatformAddress::is_mainnet_bech32m(address).map_err(|e| e.to_string())?;
    if is_mainnet != (network == Network::Mainnet) {
        return Err("address is for a different network".into());
    }
    OrchardAddress::from_bech32m_string(address)
        .map(|address| address.to_raw_bytes())
        .map_err(|e| e.to_string())
}

fn encode_shielded(raw: &[u8; 43], network: Network) -> Result<String, String> {
    OrchardAddress::from_raw_bytes(raw)
        .map(|address| address.to_bech32m_string(network))
        .map_err(|e| e.to_string())
}

/// The destination of an outgoing history entry as an address of its kind, or as hex when the
/// bytes are not one (and for the kinds this library never sends, whose bytes name no address).
fn destination_text(kind: ShieldedActivityKind, counterparty: &[u8], network: Network) -> String {
    let address = match kind {
        ShieldedActivityKind::Sent => <&[u8; 43]>::try_from(counterparty)
            .ok()
            .and_then(|raw| encode_shielded(raw, network).ok()),
        ShieldedActivityKind::Unshield => PlatformAddress::from_bytes_exact(counterparty)
            .ok()
            .map(|address| address.to_bech32m_string(network)),
        ShieldedActivityKind::Withdrawal => {
            CoreAddress::from_script(&ScriptBuf::from_bytes(counterparty.to_vec()), network)
                .ok()
                .map(|address| address.to_string())
        }
        _ => None,
    };
    address.unwrap_or_else(|| hex::encode(counterparty))
}

/// The wallet's history status, under the wallet's own names for it.
fn status_text(status: ShieldedActivityStatus) -> &'static str {
    match status {
        ShieldedActivityStatus::Pending => "PENDING",
        ShieldedActivityStatus::Confirmed => "CONFIRMED",
        ShieldedActivityStatus::Failed => "FAILED",
        ShieldedActivityStatus::Unknown => "UNKNOWN",
    }
}

/// Which way an entry moved value, seen from this wallet's part of the pool.
fn direction_text(direction: ShieldedDirection) -> &'static str {
    match direction {
        ShieldedDirection::In => "IN",
        ShieldedDirection::Out => "OUT",
        ShieldedDirection::SelfTransfer => "SELF",
    }
}

/// Start a call on the wallet `owner` has open under `alias`, which then stays open until the call is
/// done.
fn session(owner: &Owner, alias: &str) -> Result<Call<Session>, String> {
    SESSIONS.call(alias, owner)
}

/// The SDK for `network`. Mainnet and testnet use the SDK's own node list; any other network has
/// none, so the host's `host` and `port` name its one node.
fn build_sdk(
    network: Network,
    devnet: Option<String>,
    host: &str,
    port: u32,
) -> Result<(Sdk, Arc<TrustedHttpContextProvider>), String> {
    let builder = match network {
        Network::Mainnet => SdkBuilder::new_mainnet(),
        Network::Testnet => SdkBuilder::new_testnet(),
        _ => {
            if host.is_empty() {
                return Err(format!("{network:?} needs a node host and port"));
            }
            let address: SdkAddress = format!("https://{host}:{port}")
                .parse()
                .map_err(|e| format!("invalid node address: {e}"))?;
            SdkBuilder::new(AddressList::from_iter([address])).with_network(network)
        }
    };
    // Quorum keys come from Dash's quorum service, as in the mobile SDKs: no Core chain sync.
    let provider = Arc::new(
        TrustedHttpContextProvider::new(network, devnet, QUORUM_CACHE_SIZE)
            .map_err(|e| format!("quorum key provider: {e}"))?,
    );
    let sdk = builder
        .with_context_provider_arc(Arc::clone(&provider) as _)
        .build()
        .map_err(|e| format!("build sdk: {e}"))?;
    Ok((sdk, provider))
}

/// Where wallet files go: each wallet gets the folder `<network>/<alias>` in `path` (see
/// [`folder_name`]). Without it a
/// wallet would land in a temporary folder the system clears.
pub fn set_document_directory(path: String) -> SessionResult<()> {
    *lock(&DOCUMENT_DIR) = Some(PathBuf::from(path));
    Ok(())
}

/// Open the wallet of `mnemonic_seed` under `alias` for `owner` (see [`abandon`]), restoring what an
/// earlier run stored.
pub async fn initialize(
    owner: Owner,
    mnemonic_seed: Zeroizing<String>,
    account: u32,
    alias: String,
    network_name: String,
    default_host: String,
    default_port: u32,
) -> SessionResult<()> {
    let (network, devnet) = parse_network(&network_name)?;
    let seed = seed_of(&mnemonic_seed)?;
    let base = lock(&DOCUMENT_DIR)
        .clone()
        .ok_or("set the document directory before opening a wallet")?;
    let dir = wallet_directory(&base, network, devnet.as_deref(), &alias)?;
    let reservation = SESSIONS.reserve(&alias, &owner).await?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("create {dir:?}: {e}"))?;

    let (sdk, provider) = build_sdk(network, devnet, &default_host, default_port)?;
    tokio::spawn(async move {
        // Only saves the first proof check a round trip; a failure here is retried on demand.
        let _ = provider.refresh_quorum_caches().await;
    });

    let persister = Arc::new(
        SqlitePersister::open(SqlitePersisterConfig::new(dir.join("wallet.db")))
            .map_err(|e| format!("open wallet store: {e}"))?,
    );
    let events = Arc::new(SyncEvents::default());
    let workers = Workers {
        manager: Arc::new(Manager::new(
            Arc::new(sdk),
            persister,
            Arc::clone(&events) as Arc<dyn PlatformEventHandler>,
        )),
    };
    // From here a failure must shut the manager down, or its tasks keep the store's files.
    // On a task of its own, so that holds for a panic as well as for an error.
    let opening = tokio::spawn(open_wallet(
        Arc::clone(&workers.manager),
        dir,
        network,
        seed,
        account,
    ));
    let opened = opening
        .await
        .unwrap_or_else(|join| Err(format!("opening the wallet did not finish: {join}")));
    match opened {
        Ok((wallet, coordinator, address)) => {
            let given_up = reservation.open(Session {
                network,
                account,
                workers,
                wallet,
                coordinator,
                address,
                events,
                last_read: Mutex::new(StoreRead::default()),
            });
            match given_up {
                None => Ok(()),
                Some(closing) => {
                    closing.finish().await?;
                    Err("the owner went away while the wallet was being opened".into())
                }
            }
        }
        Err(error) => match workers.close().await {
            Ok(()) => {
                // Let go of the files before the alias is free.
                drop(workers);
                Err(error.into())
            }
            Err(close) => {
                reservation.close_failed(workers);
                Err(format!("{error}; and {close}: stop the alias to try again").into())
            }
        },
    }
}

/// Restore or create the wallet of `seed` in `manager` and bind its shielded keys.
async fn open_wallet(
    manager: Arc<Manager>,
    dir: PathBuf,
    network: Network,
    seed: Zeroizing<[u8; 64]>,
    account: u32,
) -> Result<(Arc<PlatformWallet>, Arc<NetworkShieldedCoordinator>, String), String> {
    manager
        .configure_shielded(dir.join("shielded.db"))
        .await
        .map_err(|e| format!("open shielded store: {e}"))?;
    let coordinator = manager
        .shielded_coordinator()
        .await
        .ok_or("shielded store not configured")?;

    manager
        .load_from_persistor()
        .await
        .map_err(|e| format!("load wallet store: {e}"))?;
    let restored = match manager.wallet_ids().await.first() {
        Some(id) => manager.get_wallet(id).await,
        None => None,
    };
    let wallet = match restored {
        Some(wallet) => wallet,
        None => manager
            .create_wallet_from_seed_bytes(
                network,
                &seed,
                WalletAccountCreationOptions::Default,
                None,
            )
            .await
            .map_err(|e| format!("create wallet: {e}"))?,
    };
    // Refuses a seed that is not this stored wallet's.
    wallet
        .bind_shielded(&seed[..], &[account], &coordinator)
        .await
        .map_err(|e| format!("bind shielded keys: {e}"))?;
    let raw = wallet
        .shielded_default_address(account)
        .await
        .ok_or("the wallet has no shielded address for this account")?;
    let address = encode_shielded(&raw, network)?;
    Ok((wallet, coordinator, address))
}

/// Close the wallet of `alias` and release its files, so the alias can be opened again. Waits for
/// the calls under way, a spend included. After an error the wallet is still held: call it again.
pub async fn stop(owner: Owner, alias: String) -> SessionResult<String> {
    if let Some(closing) = SESSIONS
        .start_close(&alias, &owner)
        .map_err(|e| format!("stop: {e}"))?
    {
        closing.finish().await.map_err(|e| format!("stop: {e}"))?;
    }
    Ok("STOPPED".to_string())
}

/// `owner` goes away: the work of closing the wallets it opened.
pub fn abandon(owner: &Owner) -> impl Iterator<Item = impl Future<Output = ()> + Send + 'static> {
    SESSIONS.abandon(owner).into_iter().map(|closing| async {
        // Nobody waits for the answer. A close that failed keeps the alias, and says so to whoever
        // opens it next.
        let _ = closing.finish().await;
    })
}

/// Start the background note sync. The wallet decides when a pass is due: the first one is at once,
/// unless the wallet caught up with the pool moments ago. The outcome of every pass reaches [`poll`]
/// through the wallet's events.
pub async fn start_sync(owner: Owner, alias: String) -> SessionResult<()> {
    session(&owner, &alias)?
        .workers
        .manager
        .shielded_sync_arc()
        .start();
    Ok(())
}

/// Stop the background note sync. The wallet stays open.
pub async fn stop_sync(owner: Owner, alias: String) -> SessionResult<()> {
    session(&owner, &alias)?
        .workers
        .manager
        .shielded_sync()
        .stop();
    Ok(())
}

/// The wallet's default shielded address.
pub async fn derive_shielded_address(owner: Owner, alias: String) -> SessionResult<Addresses> {
    Ok(Addresses {
        shielded_address: session(&owner, &alias)?.address.clone(),
    })
}

/// The next unused transparent Platform address of `account`, which an unshield can pay.
pub async fn platform_receive_address(
    owner: Owner,
    alias: String,
    account: u32,
) -> SessionResult<String> {
    let session = session(&owner, &alias)?;
    let address = session
        .wallet
        .platform()
        .next_unused_clear_funds_address(account)
        .await
        .map_err(|e| e.to_string())?;
    Ok(address.to_bech32m_string(session.network))
}

/// Sync state, balance and history, as the wallet holds them now. Makes no request, and does not
/// wait for a sync pass: while one holds the note store, the balance and history are the last read.
pub async fn poll(owner: Owner, alias: String) -> SessionResult<Poll> {
    let session = session(&owner, &alias)?;
    let events = &session.events;
    let sync_error = lock(&events.error).clone();

    let sync = session.workers.manager.shielded_sync();
    let completed = sync.last_sync_unix_seconds().is_some();
    let syncing = sync.is_syncing() || !completed;
    let status = match sync_error {
        Some(error) => format!("ERROR: {error}"),
        None if !sync.is_running() => "STOPPED".to_string(),
        None if syncing => "SYNCING".to_string(),
        None => "SYNCED".to_string(),
    };
    // The share of this pass's commitments already in the local tree. A pass with nothing to
    // add reports no target, and a finished one is complete whatever it last reported.
    let target = events.target.load(Ordering::Relaxed);
    let scan_progress = if !syncing {
        100.0
    } else if target == 0 {
        0.0
    } else {
        let committed = events.committed.load(Ordering::Relaxed).min(target);
        committed as f64 * 100.0 / target as f64
    };

    let read = match tokio::time::timeout(STORE_WAIT, read_store(&session)).await {
        Ok(read) => {
            let read = read?;
            *lock(&session.last_read) = read.clone();
            read
        }
        Err(_) => lock(&session.last_read).clone(),
    };

    Ok(Poll {
        alias,
        status,
        scan_progress,
        network_block_height: u32::try_from(events.height.load(Ordering::Relaxed))
            .unwrap_or(u32::MAX),
        available_credits: read.balance.to_string(),
        total_credits: read.balance.to_string(),
        transactions: read.transactions,
    })
}

async fn read_store(session: &Session) -> SessionResult<StoreRead> {
    let balance = session
        .wallet
        .shielded_balances(&session.coordinator)
        .await
        .map_err(|e| e.to_string())?
        .get(&session.account)
        .copied()
        .unwrap_or(0);

    let transactions = history(session)
        .await?
        .into_iter()
        .map(|entry| Transaction {
            txid: hex::encode(entry.id),
            // The wallet writes 0 for an entry it restored from a scan and cannot date.
            block_time_in_seconds: (entry.created_at_ms > 0)
                .then(|| i64::try_from(entry.created_at_ms / 1000).unwrap_or(i64::MAX)),
            mined_height: entry
                .block_height
                .map(|height| i64::try_from(height).unwrap_or(i64::MAX)),
            direction: direction_text(entry.direction).to_string(),
            value: entry.amount.to_string(),
            fee: entry.fee.map(|fee| fee.to_string()),
            to_address: (entry.direction == ShieldedDirection::Out)
                .then_some(entry.counterparty.as_deref())
                .flatten()
                .map(|counterparty| destination_text(entry.kind, counterparty, session.network)),
            memos: entry
                .memo
                .as_deref()
                .and_then(shielded_memo_text)
                .into_iter()
                .collect(),
            status: status_text(entry.status).to_string(),
        })
        .collect();
    Ok(StoreRead {
        balance,
        transactions,
    })
}

/// The wallet's newest history entries.
async fn history(session: &Session) -> Result<Vec<ShieldedActivityEntry>, String> {
    let subwallet = SubwalletId::new(session.wallet.wallet_id(), session.account);
    session
        .coordinator
        .store()
        .read()
        .await
        .get_activity(subwallet, 0, HISTORY_LIMIT)
        .map_err(|e| e.to_string())
}

/// The exact fee of a shielded transfer, and an id to send it with. Nothing is reserved.
pub async fn propose_transfer(
    owner: Owner,
    alias: String,
    amount_credits: String,
    to_address: String,
    memo: Option<String>,
) -> SessionResult<ProposalQuote> {
    let amount = parse_credits(&amount_credits)?;
    let session = session(&owner, &alias)?;
    let recipient = shielded_recipient(&to_address, session.network)?;
    let memo = match memo.filter(|text| !text.is_empty()) {
        Some(text) => ShieldedMemo::text(text).map_err(|e| e.to_string())?,
        None => ShieldedMemo::Empty,
    }
    .to_bytes();
    let proposal = session
        .wallet
        .propose_shielded_transfer(
            &session.coordinator,
            session.account,
            &recipient,
            amount,
            memo,
        )
        .await
        .map_err(|e| e.to_string())?;
    Ok(ProposalQuote {
        proposal_id: proposal.id,
        fee_credits: proposal.fee.to_string(),
    })
}

/// Send a proposed transfer. It runs with the notes and fee the proposal quoted, or is refused
/// before anything is sent when the wallet's notes changed since.
///
/// `txid` is the id [`poll`] lists the transfer under.
pub async fn create_transfer(
    owner: Owner,
    alias: String,
    proposal_id: String,
    mnemonic_seed: Zeroizing<String>,
) -> SessionResult<Spend> {
    let session = session(&owner, &alias).map_err(confirmation_refused)?;
    let sent = session
        .wallet
        .send_proposed_shielded_transfer(
            &session.coordinator,
            &proposal_id,
            || seed_of(&mnemonic_seed),
            &PROVER,
        )
        .await
        .map_err(|refusal| {
            delivery_error((refusal.delivery, refusal.proposal_stands), refusal.reason)
        })?
        // This interface hands a host the transfer, not the evidence of its wait.
        .value;
    Ok(Spend {
        txid: hex::encode(sent.activity_id),
        amount_credits: sent.amount.to_string(),
        fee_credits: sent.fee.to_string(),
        to_address: encode_shielded(&sent.recipient, session.network)
            .unwrap_or_else(|_| hex::encode(sent.recipient)),
    })
}

/// What holds the wallet's shielded transfers: while a transfer whose outcome is not known is
/// listed, or a saved one does not read back, the wallet refuses another one as not sent.
pub async fn transfer_hold(owner: Owner, alias: String) -> SessionResult<TransferHold> {
    let session = session(&owner, &alias)?;
    let hold = session
        .wallet
        .shielded_transfer_hold(&session.coordinator)
        .await
        .map_err(|e| e.to_string())?;
    let transfers = hold
        .transfers
        .into_iter()
        .map(|transfer| UnresolvedTransfer {
            account: transfer.account_index,
            txid: hex::encode(transfer.activity_id),
            to_address: transfer.recipient.map(|recipient| {
                encode_shielded(&recipient, session.network)
                    .unwrap_or_else(|_| hex::encode(recipient))
            }),
            amount_credits: transfer.amount.map(|amount| amount.to_string()),
            fee_credits: transfer.fee.map(|fee| fee.to_string()),
            started_at_seconds: transfer
                .started_at_ms
                .map(|started| i64::try_from(started / 1000).unwrap_or(i64::MAX)),
        })
        .collect();
    Ok(TransferHold {
        transfers,
        unreadable: hold.unreadable,
    })
}

/// Release the hold of one listed transfer, on the user's word that it may have been paid or may
/// still be. It cancels nothing.
pub async fn release_transfer_hold(
    owner: Owner,
    alias: String,
    account: u32,
    txid: String,
    acknowledge_possible_execution: bool,
) -> SessionResult<()> {
    let activity_id = hex::decode(&txid)
        .ok()
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
        .ok_or("the txid is not 32 bytes of hex")?;
    let session = session(&owner, &alias)?;
    session
        .wallet
        .release_shielded_transfer_hold(
            &session.coordinator,
            account,
            activity_id,
            acknowledge_possible_execution,
        )
        .await
        .map_err(|e| e.to_string().into())
}

/// Release the hold of the saved transfers that do not read back now, on the user's word.
pub async fn release_unreadable_transfer_hold(
    owner: Owner,
    alias: String,
    acknowledge_possible_execution: bool,
) -> SessionResult<()> {
    let session = session(&owner, &alias)?;
    session
        .wallet
        .release_unreadable_shielded_transfer_hold(
            &session.coordinator,
            acknowledge_possible_execution,
        )
        .await
        .map_err(|e| e.to_string().into())
}

/// Move shielded value to a transparent Platform address.
pub async fn unshield(
    owner: Owner,
    alias: String,
    to_address: String,
    amount_credits: String,
    mnemonic_seed: Zeroizing<String>,
) -> SessionResult<String> {
    let amount = parse_credits(&amount_credits).map_err(spend_refused)?;
    let seed = seed_of(&mnemonic_seed).map_err(spend_refused)?;
    let session = session(&owner, &alias).map_err(spend_refused)?;
    session
        .wallet
        .shielded_unshield_to(
            &session.coordinator,
            &seed[..],
            session.account,
            &to_address,
            amount,
            &PROVER,
        )
        .await
        .map_err(|e| spend_error("unshield", e))?;
    Ok(to_address)
}

/// Move shielded value out to a Core chain address, at `core_fee_per_byte` duffs per byte.
pub async fn shielded_withdraw(
    owner: Owner,
    alias: String,
    to_core_address: String,
    amount_credits: String,
    core_fee_per_byte: u32,
    mnemonic_seed: Zeroizing<String>,
) -> SessionResult<String> {
    let amount = parse_credits(&amount_credits).map_err(spend_refused)?;
    let seed = seed_of(&mnemonic_seed).map_err(spend_refused)?;
    let session = session(&owner, &alias).map_err(spend_refused)?;
    session
        .wallet
        .shielded_withdraw_to(
            &session.coordinator,
            &seed[..],
            session.account,
            &to_core_address,
            amount,
            core_fee_per_byte,
            &PROVER,
        )
        .await
        .map_err(|e| spend_error("shielded withdraw", e))?;
    Ok(to_core_address)
}

/// Whether `address` is a shielded address of `network`.
pub fn is_valid_address(address: String, network: String) -> bool {
    parse_network(&network)
        .and_then(|(network, _)| shielded_recipient(&address, network))
        .is_ok()
}

/// The full viewing key of the first shielded account, as hex.
pub fn derive_viewing_key(
    mnemonic_seed: Zeroizing<String>,
    network: String,
) -> SessionResult<String> {
    let (network, _) = parse_network(&network)?;
    let seed = seed_of(&mnemonic_seed)?;
    let keys = OrchardKeySet::from_seed(&seed[..], network, 0).map_err(|e| e.to_string())?;
    Ok(hex::encode(keys.viewing_keys().to_fvk_bytes()))
}

/// The default shielded address of `account`, without opening a wallet.
pub fn derive_shielded_address_from_seed(
    mnemonic_seed: Zeroizing<String>,
    network: String,
    account: u32,
) -> SessionResult<String> {
    let (network, _) = parse_network(&network)?;
    let seed = seed_of(&mnemonic_seed)?;
    let keys = OrchardKeySet::from_seed(&seed[..], network, account).map_err(|e| e.to_string())?;
    Ok(OrchardAddress::from(keys.default_address).to_bech32m_string(network))
}

/// Build the proving key now, so the first spend does not wait for it.
pub fn warm_up_prover() -> SessionResult<()> {
    PROVER.warm_up();
    Ok(())
}

/// Whether the proving key is built.
pub fn is_prover_ready() -> bool {
    PROVER.is_ready()
}

#[cfg(test)]
mod tests;
