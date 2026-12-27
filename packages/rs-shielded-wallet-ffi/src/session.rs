//! Open wallets by alias, and the calls a host makes on them.
//!
//! This module marshals. Keys, note selection, fees, proofs, sync and persistence are
//! `platform-wallet`'s; here a host's strings become its types and its results become strings.
//! The call names follow EdgeApp/dash-shielded-native (MIT), which this crate started from.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use dash_sdk::sdk::{Address as SdkAddress, AddressList};
use dash_sdk::{Sdk, SdkBuilder};
use dashcore::{Address as CoreAddress, Network, ScriptBuf};
use dpp::address_funds::{OrchardAddress, PlatformAddress};
use dpp::shielded::memo::ShieldedMemo;
use key_wallet::account::account_collection::PlatformPaymentAccountKey;
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Mnemonic;
use platform_wallet::error::{PaymentDelivery, PlatformWalletError};
use platform_wallet::events::{EventHandler, PlatformEventHandler};
use platform_wallet::manager::shielded_sync::{ShieldedSyncPassSummary, WalletShieldedOutcome};
use platform_wallet::wallet::platform_wallet::PlatformWallet;
use platform_wallet::wallet::shielded::note_selection::{ShieldedSpendAmount, ShieldedSpendKind};
use platform_wallet::wallet::shielded::prover::CachedOrchardProver;
use platform_wallet::wallet::shielded::{
    shielded_memo_text, NetworkShieldedCoordinator, OrchardKeySet, ShieldedActivityKind,
    ShieldedDirection, ShieldedStore, SubwalletId,
};
use platform_wallet::PlatformWalletManager;
use platform_wallet_storage::{SqlitePersister, SqlitePersisterConfig};
use rs_sdk_trusted_context_provider::TrustedHttpContextProvider;
use zeroize::Zeroizing;

/// Why a call failed. A spend also says whether the payment can still happen, which is the
/// wallet's own classification of its error and the one thing a host must not guess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    /// The call failed. For a call that moves no value there is nothing more to say.
    Failed(String),
    /// The spend failed and nothing was sent: the same spend may be tried again.
    NotSent(String),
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

/// A failed spend, in the class the wallet gives its error.
fn spend_error(what: &str, error: PlatformWalletError) -> SessionError {
    let message = format!("{what} failed: {error}");
    match error.payment_delivery() {
        PaymentDelivery::NotSent => SessionError::NotSent(message),
        PaymentDelivery::MaybeSent | PaymentDelivery::LockHeld(_) => {
            SessionError::MaybeSent(message)
        }
    }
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

/// How long a finished transfer waits for the wallet to record its history entry.
const HISTORY_ENTRY_WAIT: Duration = Duration::from_secs(10);

/// The prover is one process-wide key behind a unit handle.
static PROVER: CachedOrchardProver = CachedOrchardProver;

static DOCUMENT_DIR: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(|| Mutex::new(None));

static SESSIONS: LazyLock<tokio::sync::Mutex<HashMap<String, Session>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(HashMap::new()));

/// One open wallet.
struct Session {
    network: Network,
    account: u32,
    manager: Arc<Manager>,
    wallet: Arc<PlatformWallet>,
    coordinator: Arc<NetworkShieldedCoordinator>,
    /// The wallet's default shielded address, encoded once at open.
    address: String,
    /// Transfers proposed and not yet sent, by proposal id.
    proposals: HashMap<String, Proposal>,
    next_proposal: u64,
    events: Arc<SyncEvents>,
    /// The balance and history the last poll read from the note store.
    last_read: Arc<Mutex<StoreRead>>,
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

/// The handles a call needs, cloned out so the registry lock is not held across the call.
struct Handles {
    network: Network,
    account: u32,
    manager: Arc<Manager>,
    wallet: Arc<PlatformWallet>,
    coordinator: Arc<NetworkShieldedCoordinator>,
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
        if let Ok(mut error) = self.error.lock() {
            *error = failure;
        }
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
    pub block_time_in_seconds: i64,
    pub mined_height: i64,
    pub value: String,
    pub fee: Option<String>,
    pub to_address: Option<String>,
    pub memos: Vec<String>,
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
            Some(devnet) if !devnet.is_empty() => Ok((Network::Devnet, Some(devnet.to_string()))),
            _ => Err(format!("unknown network {other:?}")),
        },
    }
}

/// The 64-byte seed of a mnemonic phrase, or of a seed already given as 128 hex digits.
fn seed_of(mnemonic_seed: &str) -> Result<Zeroizing<[u8; 64]>, String> {
    let trimmed = mnemonic_seed.trim();
    if trimmed.len() == 128 {
        if let Ok(bytes) = hex::decode(trimmed).map(Zeroizing::new) {
            let mut seed = Zeroizing::new([0u8; 64]);
            seed.copy_from_slice(&bytes);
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

async fn handles(alias: &str) -> SessionResult<Handles> {
    let sessions = SESSIONS.lock().await;
    let session = sessions.get(alias).ok_or("unknown alias")?;
    Ok(Handles {
        network: session.network,
        account: session.account,
        manager: Arc::clone(&session.manager),
        wallet: Arc::clone(&session.wallet),
        coordinator: Arc::clone(&session.coordinator),
    })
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

/// Where wallet files go: each alias gets a folder of its own name in `path`. Without it a
/// wallet would land in a temporary folder the system clears.
pub fn set_document_directory(path: String) -> SessionResult<()> {
    *DOCUMENT_DIR.lock().map_err(|e| e.to_string())? = Some(PathBuf::from(path));
    Ok(())
}

/// Open the wallet of `mnemonic_seed` under `alias`, restoring what an earlier run stored.
pub async fn initialize(
    mnemonic_seed: String,
    account: u32,
    alias: String,
    network_name: String,
    default_host: String,
    default_port: u32,
) -> SessionResult<()> {
    let (network, devnet) = parse_network(&network_name)?;
    let seed = seed_of(&mnemonic_seed)?;
    if SESSIONS.lock().await.contains_key(&alias) {
        return Err(format!("alias {alias:?} is already open").into());
    }

    let base = DOCUMENT_DIR
        .lock()
        .map_err(|e| e.to_string())?
        .clone()
        .ok_or("set the document directory before opening a wallet")?;
    let dir = base.join(&alias);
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
    let manager = Arc::new(Manager::new(
        Arc::new(sdk),
        persister,
        Arc::clone(&events) as Arc<dyn PlatformEventHandler>,
    ));
    // From here a failure must close the manager, or its tasks keep the store's files claimed
    // and the alias could not be opened again in this process.
    let opened = open_wallet(&manager, &dir, network, &seed, account).await;
    let (wallet, coordinator, address) = match opened {
        Ok(opened) => opened,
        Err(error) => return Err(close_after(&manager, error).await.into()),
    };

    let mut sessions = SESSIONS.lock().await;
    if sessions.contains_key(&alias) {
        drop(sessions);
        let error = format!("alias {alias:?} is already open");
        return Err(close_after(&manager, error).await.into());
    }
    sessions.insert(
        alias,
        Session {
            network,
            account,
            manager,
            wallet,
            coordinator,
            address,
            proposals: HashMap::new(),
            next_proposal: 1,
            events,
            last_read: Arc::new(Mutex::new(StoreRead::default())),
        },
    );
    Ok(())
}

/// Close a manager whose wallet did not open, and say so when it did not close cleanly.
async fn close_after(manager: &Manager, error: String) -> String {
    let report = manager.shutdown().await;
    if report.all_clean() {
        error
    } else {
        format!("{error}; and the wallet did not close cleanly: {report:?}")
    }
}

/// Restore or create the wallet of `seed` in `manager` and bind its shielded keys.
async fn open_wallet(
    manager: &Manager,
    dir: &Path,
    network: Network,
    seed: &[u8; 64],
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
                seed,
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

/// Close the wallet of `alias` and release its files, so the alias can be opened again.
pub async fn stop(alias: String) -> SessionResult<String> {
    let Some(session) = SESSIONS.lock().await.remove(&alias) else {
        return Ok("STOPPED".to_string());
    };
    // Shut down even when the pass did not drain: a manager left running keeps the store's
    // files claimed, and the alias is already out of the registry.
    let drained = session.manager.shielded_sync().quiesce().await;
    let report = session.manager.shutdown().await;
    if !drained {
        return Err(format!("stop {alias}: a sync pass did not finish").into());
    }
    if !report.all_clean() {
        return Err(format!("stop {alias}: shutdown not clean: {report:?}").into());
    }
    Ok("STOPPED".to_string())
}

/// Start the background note sync, with a first pass at once.
pub async fn start_sync(alias: String) -> SessionResult<()> {
    let sync = handles(&alias).await?.manager.shielded_sync_arc();
    Arc::clone(&sync).start();
    tokio::spawn(async move {
        // Its outcome reaches `poll` through the wallet's events, like every later pass.
        sync.sync_now(true).await;
    });
    Ok(())
}

/// Stop the background note sync. The wallet stays open.
pub async fn stop_sync(alias: String) -> SessionResult<()> {
    let manager = handles(&alias).await?.manager;
    manager.shielded_sync().stop();
    Ok(())
}

/// The wallet's default shielded address.
pub async fn derive_shielded_address(alias: String) -> SessionResult<Addresses> {
    let sessions = SESSIONS.lock().await;
    let session = sessions.get(&alias).ok_or("unknown alias")?;
    Ok(Addresses {
        shielded_address: session.address.clone(),
    })
}

/// The next unused transparent Platform address of `account`, which an unshield can pay.
pub async fn platform_receive_address(alias: String, account: u32) -> SessionResult<String> {
    let Handles {
        wallet, network, ..
    } = handles(&alias).await?;
    let account_key = PlatformPaymentAccountKey {
        account: ChildIndex::new(account).map_err(|e| e.to_string())?,
        key_class: ChildIndex::ZERO,
    };
    let address = wallet
        .platform()
        .next_unused_receive_address(account_key)
        .await
        .map_err(|e| e.to_string())?;
    Ok(address.to_bech32m_string(network))
}

/// Sync state, balance and history, as the wallet holds them now. Makes no request, and does not
/// wait for a sync pass: while one holds the note store, the balance and history are the last read.
pub async fn poll(alias: String) -> SessionResult<Poll> {
    let (h, events, last_read) = {
        let sessions = SESSIONS.lock().await;
        let session = sessions.get(&alias).ok_or("unknown alias")?;
        (
            Handles {
                network: session.network,
                account: session.account,
                manager: Arc::clone(&session.manager),
                wallet: Arc::clone(&session.wallet),
                coordinator: Arc::clone(&session.coordinator),
            },
            Arc::clone(&session.events),
            Arc::clone(&session.last_read),
        )
    };
    let sync_error = events.error.lock().ok().and_then(|error| error.clone());

    let sync = h.manager.shielded_sync();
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

    let read = match tokio::time::timeout(STORE_WAIT, read_store(&h)).await {
        Ok(read) => {
            let read = read?;
            if let Ok(mut last) = last_read.lock() {
                *last = read.clone();
            }
            read
        }
        Err(_) => last_read.lock().map_err(|e| e.to_string())?.clone(),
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

async fn read_store(h: &Handles) -> SessionResult<StoreRead> {
    let balance = h
        .wallet
        .shielded_balances(&h.coordinator)
        .await
        .map_err(|e| e.to_string())?
        .get(&h.account)
        .copied()
        .unwrap_or(0);

    let subwallet = SubwalletId::new(h.wallet.wallet_id(), h.account);
    let entries = h
        .coordinator
        .store()
        .read()
        .await
        .get_activity(subwallet, 0, HISTORY_LIMIT)
        .map_err(|e| e.to_string())?;
    let transactions = entries
        .into_iter()
        .map(|entry| Transaction {
            txid: hex::encode(entry.id),
            block_time_in_seconds: i64::try_from(entry.created_at_ms / 1000).unwrap_or(i64::MAX),
            mined_height: entry
                .block_height
                .map_or(0, |height| i64::try_from(height).unwrap_or(i64::MAX)),
            value: entry.amount.to_string(),
            fee: entry.fee.map(|fee| fee.to_string()),
            to_address: (entry.direction == ShieldedDirection::Out)
                .then_some(entry.counterparty.as_deref())
                .flatten()
                .map(|counterparty| destination_text(entry.kind, counterparty, h.network)),
            memos: entry
                .memo
                .as_deref()
                .and_then(shielded_memo_text)
                .into_iter()
                .collect(),
        })
        .collect();
    Ok(StoreRead {
        balance,
        transactions,
    })
}

/// The exact fee of a shielded transfer, and an id to send it with. Nothing is reserved.
pub async fn propose_transfer(
    alias: String,
    amount_credits: String,
    to_address: String,
    memo: Option<String>,
) -> SessionResult<ProposalQuote> {
    let amount = parse_credits(&amount_credits)?;
    let h = handles(&alias).await?;
    let recipient = shielded_recipient(&to_address, h.network)?;
    let memo = match memo.filter(|text| !text.is_empty()) {
        Some(text) => ShieldedMemo::text(text).map_err(|e| e.to_string())?,
        None => ShieldedMemo::Empty,
    }
    .to_bytes();
    let plan = h
        .wallet
        .shielded_plan_spend(
            &h.coordinator,
            h.account,
            ShieldedSpendKind::Transfer,
            ShieldedSpendAmount::Exact(amount),
        )
        .await
        .map_err(|e| e.to_string())?;

    let mut sessions = SESSIONS.lock().await;
    let session = sessions.get_mut(&alias).ok_or("unknown alias")?;
    let proposal_id = format!("p-{}", session.next_proposal);
    session.next_proposal += 1;
    session.proposals.insert(
        proposal_id.clone(),
        Proposal {
            to_address,
            recipient,
            amount,
            memo,
            fee: plan.fee,
            plan_digest: plan.digest,
        },
    );
    Ok(ProposalQuote {
        proposal_id,
        fee_credits: plan.fee.to_string(),
    })
}

/// Send a proposed transfer. It runs with the notes and fee the proposal quoted, or is refused
/// before anything is sent when the wallet's notes changed since.
///
/// `txid` is the id of the transfer's history entry, and empty when the wallet had not recorded
/// the entry within a few seconds of sending: the transfer is sent either way.
pub async fn create_transfer(
    alias: String,
    proposal_id: String,
    mnemonic_seed: String,
) -> SessionResult<Spend> {
    let seed = seed_of(&mnemonic_seed)?;
    let proposal = {
        let mut sessions = SESSIONS.lock().await;
        let session = sessions.get_mut(&alias).ok_or("unknown alias")?;
        session
            .proposals
            .remove(&proposal_id)
            .ok_or("unknown proposal")?
    };
    let h = handles(&alias).await?;
    let subwallet = SubwalletId::new(h.wallet.wallet_id(), h.account);
    let before = outgoing_ids(&h.coordinator, subwallet).await?;

    h.wallet
        .shielded_transfer_to_with_plan(
            &h.coordinator,
            &seed[..],
            h.account,
            &proposal.recipient,
            proposal.amount,
            proposal.memo,
            &PROVER,
            Some(&proposal.plan_digest),
        )
        .await
        .map_err(|e| spend_error("shielded transfer", e))?;

    // The transfer is sent. It returns no id; the wallet records it as a new outgoing history
    // entry, whose id is the one `poll` lists it under. From here nothing may fail: an error
    // would read as a transfer that did not happen.
    let deadline = tokio::time::Instant::now() + HISTORY_ENTRY_WAIT;
    let txid = loop {
        let recorded = outgoing_ids(&h.coordinator, subwallet)
            .await
            .ok()
            .and_then(|now| now.difference(&before).next().map(hex::encode));
        if let Some(id) = recorded {
            break id;
        }
        if tokio::time::Instant::now() >= deadline {
            break String::new();
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    Ok(Spend {
        txid,
        amount_credits: proposal.amount.to_string(),
        fee_credits: proposal.fee.to_string(),
        to_address: proposal.to_address,
    })
}

async fn outgoing_ids(
    coordinator: &NetworkShieldedCoordinator,
    subwallet: SubwalletId,
) -> SessionResult<HashSet<[u8; 32]>> {
    Ok(coordinator
        .store()
        .read()
        .await
        .get_activity(subwallet, 0, HISTORY_LIMIT)
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|entry| entry.direction == ShieldedDirection::Out)
        .map(|entry| entry.id)
        .collect())
}

/// Move shielded value to a transparent Platform address.
pub async fn unshield(
    alias: String,
    to_address: String,
    amount_credits: String,
    mnemonic_seed: String,
) -> SessionResult<String> {
    let amount = parse_credits(&amount_credits)?;
    let seed = seed_of(&mnemonic_seed)?;
    let h = handles(&alias).await?;
    h.wallet
        .shielded_unshield_to(
            &h.coordinator,
            &seed[..],
            h.account,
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
    mnemonic_seed: String,
) -> SessionResult<String> {
    let amount = parse_credits(&amount_credits)?;
    let seed = seed_of(&mnemonic_seed)?;
    let h = handles(&alias).await?;
    h.wallet
        .shielded_withdraw_to(
            &h.coordinator,
            &seed[..],
            h.account,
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
pub fn derive_viewing_key(mnemonic_seed: String, network: String) -> SessionResult<String> {
    let (network, _) = parse_network(&network)?;
    let seed = seed_of(&mnemonic_seed)?;
    let keys = OrchardKeySet::from_seed(&seed[..], network, 0).map_err(|e| e.to_string())?;
    Ok(hex::encode(keys.viewing_keys().to_fvk_bytes()))
}

/// The default shielded address of `account`, without opening a wallet.
pub fn derive_shielded_address_from_seed(
    mnemonic_seed: String,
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
