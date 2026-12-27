//! Open wallets by alias, and the calls a host makes on them.
//!
//! This module marshals. Keys, note selection, fees, proofs, sync and persistence are
//! `platform-wallet`'s; here a host's strings become its types and its results become strings.
//! The call names follow EdgeApp/dash-shielded-native (MIT), which this crate started from.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::{Component, Path, PathBuf};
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
    refused_before_submission_payment_class, PaymentDelivery, PlatformWalletError,
};
use platform_wallet::events::{EventHandler, PlatformEventHandler};
use platform_wallet::manager::shielded_sync::{ShieldedSyncPassSummary, WalletShieldedOutcome};
use platform_wallet::wallet::platform_wallet::PlatformWallet;
use platform_wallet::wallet::shielded::note_selection::{ShieldedSpendAmount, ShieldedSpendKind};
use platform_wallet::wallet::shielded::prover::CachedOrchardProver;
use platform_wallet::wallet::shielded::{
    shielded_memo_text, NetworkShieldedCoordinator, OrchardKeySet, ShieldedActivityEntry,
    ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection, ShieldedStore, SubwalletId,
};
use platform_wallet::PlatformWalletManager;
use platform_wallet_storage::{SqlitePersister, SqlitePersisterConfig};
use rs_sdk_trusted_context_provider::{get_quorum_base_url, TrustedHttpContextProvider};
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use crate::registry::{Call, Closable, Registry};

/// Why a call failed. A spend also says whether the payment can still happen, which is the
/// wallet's own classification of its error and the one thing a host must not guess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    /// The call failed. For a call that moves no value there is nothing more to say.
    Failed(String),
    /// The spend failed and nothing was sent: the same spend may be tried again.
    ///
    /// `retryable` is the wallet's answer to whether the same call can still go through. A proposal
    /// that is not needs a new one.
    NotSent { reason: String, retryable: bool },
    /// The spend may have been sent and may still execute: wait for it to appear in the
    /// history, and do not send it a second time.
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
    /// Transfers proposed and not sent, by proposal id.
    proposals: Mutex<HashMap<String, Quote>>,
    events: Arc<SyncEvents>,
    /// The balance and history the last poll read from the note store.
    last_read: Mutex<StoreRead>,
}

/// What runs behind an open wallet, and has to stop before its files are free.
struct Workers {
    manager: Arc<Manager>,
    /// The first passes [`start_sync`] spawned, which hold the wallet's stores while they run.
    passes: Mutex<Vec<JoinHandle<()>>>,
}

impl From<Session> for Workers {
    fn from(session: Session) -> Self {
        session.workers
    }
}

impl Closable for Workers {
    async fn close(&self) -> Result<(), String> {
        // Seals the sync and drains its pass, so the spawned passes below end at once.
        let report = self.manager.shutdown().await;
        if !report.all_clean() {
            return Err(format!("the wallet did not shut down cleanly: {report:?}"));
        }
        let passes = std::mem::take(&mut *lock(&self.passes));
        for pass in passes {
            // A pass that panicked has let go of the wallet as well.
            let _ = pass.await;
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

/// A transfer the host asked a fee for. `plan_digest` is the wallet's own id of the notes and fee
/// it quoted, so the send either runs exactly that selection or is refused.
struct Proposal {
    to_address: String,
    recipient: [u8; 43],
    amount: u64,
    memo: [u8; 36],
    fee: u64,
    plan_digest: [u8; 32],
}

/// What a proposal id stands for until a transfer is sent with it.
enum Quote {
    Waiting(Proposal),
    /// Not sent, and the wallet says the same transfer is refused again, as when its notes were
    /// spent since. The id keeps that answer: forgotten, it would read as one that may have paid.
    Refused(String),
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

pub struct Addresses {
    pub shielded_address: String,
}

#[derive(Clone)]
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

pub struct Poll {
    pub alias: String,
    pub status: String,
    pub scan_progress: f64,
    pub network_block_height: u32,
    pub available_credits: String,
    pub total_credits: String,
    pub transactions: Vec<Transaction>,
}

pub struct ProposalQuote {
    pub proposal_id: String,
    pub fee_credits: String,
}

#[derive(Debug)]
pub struct Spend {
    pub txid: String,
    pub amount_credits: String,
    pub fee_credits: String,
    pub to_address: String,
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

/// The folder of the wallet `alias` on a network, `<base>/<network>/<alias>`. Each devnet has its
/// own: the stores record only that they are of a devnet, not of which.
fn wallet_directory(
    base: &Path,
    network: Network,
    devnet: Option<&str>,
    alias: &str,
) -> Result<PathBuf, String> {
    let mut components = Path::new(alias).components();
    let is_one_name = matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(name)), None) if name == alias
    );
    if !is_one_name {
        return Err("alias must be the name of one folder".into());
    }
    let network = match devnet {
        Some(devnet) => format!("devnet-{devnet}"),
        None => network.to_string(),
    };
    Ok(base.join(network).join(alias))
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

fn parse_credits(amount_credits: &str) -> Result<u64, String> {
    let amount: u64 = amount_credits
        .parse()
        .map_err(|_| "amount must be a whole number of credits".to_string())?;
    if amount == 0 {
        return Err("amount must be greater than zero".into());
    }
    Ok(amount)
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

/// Start a call on the open wallet of `alias`, which then stays open until the call is done.
fn session(alias: &str) -> Result<Call<Session>, String> {
    SESSIONS.call(alias)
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

/// Where wallet files go: each wallet gets the folder `<network>/<alias>` in `path`. Without it a
/// wallet would land in a temporary folder the system clears.
pub fn set_document_directory(path: String) -> SessionResult<()> {
    *lock(&DOCUMENT_DIR) = Some(PathBuf::from(path));
    Ok(())
}

/// Open the wallet of `mnemonic_seed` under `alias`, restoring what an earlier run stored.
pub async fn initialize(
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
    let reservation = SESSIONS.reserve(&alias)?;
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
        passes: Mutex::new(Vec::new()),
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
            reservation.open(Session {
                network,
                account,
                workers,
                wallet,
                coordinator,
                address,
                proposals: Mutex::new(HashMap::new()),
                events,
                last_read: Mutex::new(StoreRead::default()),
            });
            Ok(())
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
pub async fn stop(alias: String) -> SessionResult<String> {
    SESSIONS
        .close(&alias)
        .await
        .map_err(|e| format!("stop: {e}"))?;
    Ok("STOPPED".to_string())
}

/// Start the background note sync, with a first pass at once.
pub async fn start_sync(alias: String) -> SessionResult<()> {
    let session = session(&alias)?;
    let sync = session.workers.manager.shielded_sync_arc();
    Arc::clone(&sync).start();
    let mut passes = lock(&session.workers.passes);
    passes.retain(|pass| !pass.is_finished());
    passes.push(tokio::spawn(async move {
        // Its outcome reaches `poll` through the wallet's events, like every later pass.
        sync.sync_now(true).await;
    }));
    Ok(())
}

/// Stop the background note sync. The wallet stays open.
pub async fn stop_sync(alias: String) -> SessionResult<()> {
    session(&alias)?.workers.manager.shielded_sync().stop();
    Ok(())
}

/// The wallet's default shielded address.
pub async fn derive_shielded_address(alias: String) -> SessionResult<Addresses> {
    Ok(Addresses {
        shielded_address: session(&alias)?.address.clone(),
    })
}

/// The next unused transparent Platform address of `account`, which an unshield can pay.
pub async fn platform_receive_address(alias: String, account: u32) -> SessionResult<String> {
    let session = session(&alias)?;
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
pub async fn poll(alias: String) -> SessionResult<Poll> {
    let session = session(&alias)?;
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
    alias: String,
    amount_credits: String,
    to_address: String,
    memo: Option<String>,
) -> SessionResult<ProposalQuote> {
    let amount = parse_credits(&amount_credits)?;
    let session = session(&alias)?;
    let recipient = shielded_recipient(&to_address, session.network)?;
    let memo = match memo.filter(|text| !text.is_empty()) {
        Some(text) => ShieldedMemo::text(text).map_err(|e| e.to_string())?,
        None => ShieldedMemo::Empty,
    }
    .to_bytes();
    let plan = session
        .wallet
        .shielded_plan_spend(
            &session.coordinator,
            session.account,
            ShieldedSpendKind::Transfer,
            ShieldedSpendAmount::Exact(amount),
        )
        .await
        .map_err(|e| e.to_string())?;

    let proposal_id = new_proposal_id()?;
    lock(&session.proposals).insert(
        proposal_id.clone(),
        Quote::Waiting(Proposal {
            to_address,
            recipient,
            amount,
            memo,
            fee: plan.fee,
            plan_digest: plan.digest,
        }),
    );
    Ok(ProposalQuote {
        proposal_id,
        fee_credits: plan.fee.to_string(),
    })
}

/// An id no other proposal has, of this wallet or of any other, in this process or an earlier one:
/// a host that still holds an old id must have it refused, never have it name a new transfer.
fn new_proposal_id() -> Result<String, String> {
    let mut id = [0u8; 16];
    getrandom::getrandom(&mut id).map_err(|e| format!("proposal id: {e}"))?;
    Ok(format!("p-{}", hex::encode(id)))
}

/// Send a proposed transfer. It runs with the notes and fee the proposal quoted, or is refused
/// before anything is sent when the wallet's notes changed since.
///
/// `txid` is the id [`poll`] lists the transfer under.
pub async fn create_transfer(
    alias: String,
    proposal_id: String,
    mnemonic_seed: Zeroizing<String>,
) -> SessionResult<Spend> {
    let session = session(&alias).map_err(confirmation_unplaced)?;
    let (proposal, seed) =
        take_proposal(&mut lock(&session.proposals), &proposal_id, &mnemonic_seed)?;

    let sent = session
        .wallet
        .shielded_transfer_to_with_plan(
            &session.coordinator,
            &seed[..],
            session.account,
            &proposal.recipient,
            proposal.amount,
            proposal.memo,
            &PROVER,
            Some(&proposal.plan_digest),
        )
        .await;
    match sent {
        Ok(activity_id) => Ok(Spend {
            txid: hex::encode(activity_id),
            amount_credits: proposal.amount.to_string(),
            fee_credits: proposal.fee.to_string(),
            to_address: proposal.to_address,
        }),
        Err(error) => {
            let error = spend_error("shielded transfer", error);
            if let Some(quote) = quote_after(&error, proposal) {
                lock(&session.proposals).insert(proposal_id, quote);
            }
            Err(error)
        }
    }
}

/// Take the proposal `id` to send it, with the seed that signs it. The id is looked up first: only
/// a proposal that is here is known not to be sent, whatever else is wrong with the call.
fn take_proposal(
    quotes: &mut HashMap<String, Quote>,
    id: &str,
    mnemonic_seed: &str,
) -> SessionResult<(Proposal, Zeroizing<[u8; 64]>)> {
    match quotes.remove(id) {
        Some(Quote::Waiting(proposal)) => match seed_of(mnemonic_seed) {
            Ok(seed) => Ok((proposal, seed)),
            Err(reason) => {
                quotes.insert(id.to_string(), Quote::Waiting(proposal));
                Err(spend_refused(reason))
            }
        },
        Some(Quote::Refused(reason)) => {
            quotes.insert(id.to_string(), Quote::Refused(reason.clone()));
            Err(SessionError::NotSent {
                reason,
                retryable: false,
            })
        }
        None => Err(confirmation_unplaced(
            "this proposal is not waiting to be sent: it was used already, or quoted before the \
             wallet was last opened",
        )),
    }
}

/// What the id of a transfer that failed with `error` stands for from now on. Nothing once the
/// transfer may have been sent. Otherwise the wallet's `retryable` decides.
fn quote_after(error: &SessionError, proposal: Proposal) -> Option<Quote> {
    match error {
        SessionError::NotSent {
            retryable: true, ..
        } => Some(Quote::Waiting(proposal)),
        SessionError::NotSent { reason, .. } => Some(Quote::Refused(reason.clone())),
        SessionError::MaybeSent(_) | SessionError::Failed(_) => None,
    }
}

/// A confirmation that did not get as far as its proposal: the wallet is not open, or does not hold
/// the id. This call sent nothing, but an earlier one with the same id may have, its answer lost
/// with the process that waited for it. [`SessionError::NotSent`] would invite the host to quote
/// and pay again.
pub fn confirmation_unplaced(reason: impl ToString) -> SessionError {
    SessionError::MaybeSent(format!(
        "{}; an earlier call with this proposal may have sent it",
        reason.to_string()
    ))
}

/// Move shielded value to a transparent Platform address.
pub async fn unshield(
    alias: String,
    to_address: String,
    amount_credits: String,
    mnemonic_seed: Zeroizing<String>,
) -> SessionResult<String> {
    let amount = parse_credits(&amount_credits).map_err(spend_refused)?;
    let seed = seed_of(&mnemonic_seed).map_err(spend_refused)?;
    let session = session(&alias).map_err(spend_refused)?;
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
    alias: String,
    to_core_address: String,
    amount_credits: String,
    core_fee_per_byte: u32,
    mnemonic_seed: Zeroizing<String>,
) -> SessionResult<String> {
    let amount = parse_credits(&amount_credits).map_err(spend_refused)?;
    let seed = seed_of(&mnemonic_seed).map_err(spend_refused)?;
    let session = session(&alias).map_err(spend_refused)?;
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
