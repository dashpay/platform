//! Shared test harness for DashPay payment, rescan, reconciliation, and drain tests.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use dashcore::{Address, OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Txid};
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use key_wallet::account::account_collection::DashpayAccountKey;
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::{ChildIndex, DerivationPath, ExtendedPubKey};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{
    OutputDetail, OutputRole, TransactionDirection, TransactionRecord,
};
use key_wallet::managed_account::ManagedCoreFundsAccount;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::transaction_checking::{TransactionContext, TransactionType};
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::{Network, Utxo, Wallet};
use zeroize::Zeroizing;

use crate::broadcaster::{SpvBroadcaster, TransactionBroadcaster};
use crate::changeset::traits::ListedCoreTxid;
#[cfg(feature = "shielded")]
use crate::changeset::ShieldedSyncStartState;
use crate::changeset::{
    ClientStartState, ClientWalletStartState, DashPayBackfillRecord, IdentityManagerStartState,
    PersistenceCapabilities, PersistenceError, PersistenceErrorKind, PlatformWalletChangeSet,
    PlatformWalletPersistence,
};
use crate::events::PlatformEventHandler;
use crate::test_support::doubles::{mock_testnet_sdk, NoopEventHandler, ScriptedBroadcaster};
use crate::util::lock_unpoisoned;
use crate::wallet::core::CoreWallet;
use crate::wallet::identity::crypto::dip14::derive_contact_xpub;
use crate::wallet::identity::crypto::provider::SeedCryptoProvider;
use crate::wallet::identity::{ContactRequest, EstablishedContact, IdentityWallet};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;
use crate::PlatformWalletManager;

pub(super) const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon about";

pub(super) fn test_seed() -> [u8; 64] {
    *Mnemonic::from_phrase(TEST_MNEMONIC)
        .expect("valid mnemonic")
        .to_seed("")
}

pub(super) fn test_signer_and_provider() -> (SeedSigner, SeedCryptoProvider) {
    let seed = test_seed();
    (
        SeedSigner::new(seed, Network::Testnet),
        SeedCryptoProvider::from_seed(seed, Network::Testnet),
    )
}

pub(super) fn test_receiving_xpub(owner: &Identifier, contact: &Identifier) -> ExtendedPubKey {
    test_receiving_xpub_at(owner, contact, 0)
}

pub(super) fn test_receiving_xpub_at(
    owner: &Identifier,
    contact: &Identifier,
    account_index: u32,
) -> ExtendedPubKey {
    let wallet = Wallet::from_seed_bytes(
        test_seed(),
        Network::Testnet,
        WalletAccountCreationOptions::None,
    )
    .expect("seed wallet");
    derive_contact_xpub(&wallet, Network::Testnet, account_index, owner, contact)
        .expect("derive receiving xpub")
        .xpub
}

pub(super) fn test_encrypted_xpub(
    owner: &Identifier,
    contact: &Identifier,
    shared_key: [u8; 32],
) -> Vec<u8> {
    let wallet = Wallet::from_seed_bytes(
        test_seed(),
        Network::Testnet,
        WalletAccountCreationOptions::None,
    )
    .expect("seed wallet");
    let compact = derive_contact_xpub(&wallet, Network::Testnet, 0, owner, contact)
        .expect("derive compact xpub")
        .compact
        .to_bytes();
    platform_encryption::encrypt_extended_public_key(&shared_key, &[0x11u8; 16], &compact)
}

pub(super) fn bare_identity(id_bytes: [u8; 32]) -> Identity {
    Identity::V0(IdentityV0 {
        id: Identifier::from(id_bytes),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    })
}

pub(super) fn identity_with_key(
    id_bytes: [u8; 32],
    key_id: u32,
    key_type: KeyType,
    purpose: Purpose,
) -> Identity {
    let data = EcdsaSecretKey::from_bytes(&[0x37u8; 32])
        .expect("secret")
        .public_key()
        .to_compressed()
        .to_vec();
    Identity::V0(IdentityV0 {
        id: Identifier::from(id_bytes),
        public_keys: [(
            key_id,
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id: key_id,
                purpose,
                security_level: SecurityLevel::HIGH,
                contract_bounds: None,
                key_type,
                read_only: false,
                data: data.into(),
                disabled_at: None,
            }),
        )]
        .into_iter()
        .collect(),
        balance: 0,
        revision: 0,
    })
}

// ---------------------------------------------------------------------------
// Unified configurable test persister (replaces 10 bespoke mock structs)
// ---------------------------------------------------------------------------

type StoreHook = Box<dyn Fn(WalletId, &PlatformWalletChangeSet) + Send + Sync>;

pub(super) struct DashPayTestPersister {
    pub(super) stores: Mutex<Vec<(WalletId, PlatformWalletChangeSet)>>,
    pub(super) fail_stores: Mutex<bool>,
    pub(super) refuse_stores: Mutex<bool>,
    pub(super) refused_attempts: AtomicUsize,
    pub(super) panic_next_store: Mutex<bool>,
    pub(super) buffered: Mutex<bool>,
    pub(super) fail_flushes: Mutex<bool>,
    pub(super) non_atomic: Mutex<bool>,
    pub(super) no_account_writer: Mutex<bool>,
    pub(super) stores_backfill: AtomicBool,
    pub(super) partial_rounds: Mutex<bool>,
    pub(super) reject_account_rounds: Mutex<bool>,
    pub(super) account_gate: Mutex<Option<mpsc::Receiver<()>>>,
    pub(super) gate_entered: AtomicBool,
    pub(super) flushes: AtomicUsize,
    pub(super) fail_payment_records: Mutex<bool>,
    pub(super) overtaken_by: Mutex<Option<WalletPersister>>,
    pub(super) overtaking_puts_back: AtomicBool,
    overtaking: AtomicBool,
    pub(super) allow_stores_then_fail: Mutex<Option<usize>>,
    pub(super) on_store: Mutex<Option<StoreHook>>,
    // Core tx record table
    pub(super) records: Mutex<BTreeMap<Txid, TransactionRecord>>,
    pub(super) read_error_kind: Mutex<Option<PersistenceErrorKind>>,
    pub(super) permanently_unreadable: Mutex<BTreeSet<Txid>>,
    pub(super) listed_but_unavailable: Mutex<BTreeSet<Txid>>,
    pub(super) not_wallet_funded: Mutex<BTreeSet<Txid>>,
    pub(super) enumeration_unsupported: Mutex<bool>,
    pub(super) list_wallet_core_txids_calls: AtomicUsize,
    pub(super) get_core_tx_record_calls: AtomicUsize,
    // Load snapshots & reread gate
    pub(super) load_queue: Mutex<VecDeque<ClientStartState>>,
    pub(super) load_default: Mutex<Option<ClientStartState>>,
    pub(super) loads: AtomicUsize,
    pub(super) reread_gate: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}

impl Default for DashPayTestPersister {
    fn default() -> Self {
        Self {
            stores: Mutex::default(),
            fail_stores: Mutex::new(false),
            refuse_stores: Mutex::new(false),
            refused_attempts: AtomicUsize::new(0),
            panic_next_store: Mutex::new(false),
            buffered: Mutex::new(false),
            fail_flushes: Mutex::new(false),
            non_atomic: Mutex::new(false),
            no_account_writer: Mutex::new(false),
            stores_backfill: AtomicBool::new(true),
            partial_rounds: Mutex::new(false),
            reject_account_rounds: Mutex::new(false),
            account_gate: Mutex::new(None),
            gate_entered: AtomicBool::new(false),
            flushes: AtomicUsize::new(0),
            fail_payment_records: Mutex::new(false),
            overtaken_by: Mutex::new(None),
            overtaking_puts_back: AtomicBool::new(false),
            overtaking: AtomicBool::new(false),
            allow_stores_then_fail: Mutex::new(None),
            on_store: Mutex::new(None),
            records: Mutex::default(),
            read_error_kind: Mutex::new(None),
            permanently_unreadable: Mutex::default(),
            listed_but_unavailable: Mutex::default(),
            not_wallet_funded: Mutex::default(),
            enumeration_unsupported: Mutex::new(false),
            list_wallet_core_txids_calls: AtomicUsize::new(0),
            get_core_tx_record_calls: AtomicUsize::new(0),
            load_queue: Mutex::default(),
            load_default: Mutex::new(None),
            loads: AtomicUsize::new(0),
            reread_gate: Mutex::new(None),
        }
    }
}

impl DashPayTestPersister {
    pub(super) fn with_start_state(state: ClientStartState) -> Self {
        let p = Self::default();
        *lock_unpoisoned(&p.load_default) = Some(state);
        p
    }

    pub(super) fn sequenced(stale: ClientStartState, current: ClientStartState) -> Self {
        let p = Self::with_start_state(current);
        lock_unpoisoned(&p.load_queue).push_back(stale);
        p
    }

    pub(super) fn last_backfill_store(&self) -> Option<PlatformWalletChangeSet> {
        lock_unpoisoned(&self.stores)
            .iter()
            .rev()
            .map(|(_, cs)| cs)
            .find(|cs| cs.dashpay_backfill.is_some())
            .cloned()
    }

    pub(super) fn external_pool_snapshots(&self) -> Vec<Vec<key_wallet::AddressInfo>> {
        lock_unpoisoned(&self.stores)
            .iter()
            .flat_map(|(_, cs)| &cs.account_address_pools)
            .filter(|pool| {
                matches!(
                    pool.account_type,
                    AccountType::DashpayExternalAccount { .. }
                )
            })
            .map(|pool| pool.addresses.clone())
            .collect()
    }
}

impl PlatformWalletPersistence for DashPayTestPersister {
    fn store_commits_inline(&self) -> bool {
        !*lock_unpoisoned(&self.buffered)
    }

    fn stores_dashpay_backfill(&self) -> bool {
        self.stores_backfill.load(Ordering::SeqCst)
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        let atomic = if *lock_unpoisoned(&self.non_atomic) {
            PersistenceCapabilities::NONE
        } else {
            PersistenceCapabilities::ATOMIC_CHANGESETS
        };
        let accounts = if *lock_unpoisoned(&self.no_account_writer) {
            PersistenceCapabilities::NONE
        } else {
            PersistenceCapabilities::ACCOUNT_ADDRESS_POOLS
        };
        atomic.union(accounts)
    }

    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if let Some(hook) = lock_unpoisoned(&self.on_store).as_ref() {
            hook(wallet_id, &changeset);
        }
        {
            let mut budget = lock_unpoisoned(&self.allow_stores_then_fail);
            match budget.as_mut() {
                Some(0) => return Err(PersistenceError::backend("injected store failure")),
                Some(remaining) => *remaining -= 1,
                None => {}
            }
        }
        if *lock_unpoisoned(&self.fail_stores)
            || (*lock_unpoisoned(&self.fail_payment_records)
                && changeset.dashpay_payments_overlay.is_some())
        {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Transient,
                "injected store failure",
            ));
        }
        if *lock_unpoisoned(&self.refuse_stores) {
            self.refused_attempts.fetch_add(1, Ordering::SeqCst);
            return Err(PersistenceError::backend("injected store refusal"));
        }
        if std::mem::take(&mut *lock_unpoisoned(&self.panic_next_store)) {
            panic!("test persister: injected store panic");
        }
        if !changeset.account_registrations.is_empty() {
            if let Some(gate) = lock_unpoisoned(&self.account_gate).take() {
                self.gate_entered.store(true, Ordering::SeqCst);
                let _ = gate.recv();
            }
        }
        if *lock_unpoisoned(&self.reject_account_rounds)
            && !changeset.account_registrations.is_empty()
        {
            let kept = PlatformWalletChangeSet {
                contacts: changeset.contacts,
                ..Default::default()
            };
            lock_unpoisoned(&self.stores).push((wallet_id, kept));
            return Err(PersistenceError::backend("injected account write failure"));
        }
        if *lock_unpoisoned(&self.partial_rounds)
            && changeset.dashpay_backfill.is_some()
            && changeset
                .core
                .as_ref()
                .is_some_and(|core| core.synced_height.is_some())
        {
            let kept = PlatformWalletChangeSet {
                dashpay_backfill: changeset.dashpay_backfill,
                ..Default::default()
            };
            lock_unpoisoned(&self.stores).push((wallet_id, kept));
            return Err(PersistenceError::backend("injected cursor write failure"));
        }
        lock_unpoisoned(&self.stores).push((wallet_id, changeset));
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.flushes.fetch_add(1, Ordering::SeqCst);
        let overtaking = lock_unpoisoned(&self.overtaken_by).take();
        let puts_back = self.overtaking_puts_back.load(Ordering::SeqCst);
        if let Some(persister) = overtaking {
            self.overtaking.store(true, Ordering::SeqCst);
            let overtook = persister.flush();
            self.overtaking.store(false, Ordering::SeqCst);
            assert!(overtook.is_err_and(|error| error.is_transient() == puts_back));
            return Ok(());
        }
        if self.overtaking.load(Ordering::SeqCst) {
            return Err(if puts_back {
                PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Transient,
                    "the disk is busy",
                )
            } else {
                PersistenceError::backend("the database is corrupt")
            });
        }
        if *lock_unpoisoned(&self.fail_flushes) {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Transient,
                "injected flush failure",
            ));
        }
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let idx = self.loads.fetch_add(1, Ordering::SeqCst);
        if idx > 0 {
            if let Some((entered, release)) = lock_unpoisoned(&self.reread_gate).take() {
                let _ = entered.send(());
                let _ = release.recv();
            }
        }
        if let Some(queued) = lock_unpoisoned(&self.load_queue).pop_front() {
            return Ok(queued);
        }
        Ok(lock_unpoisoned(&self.load_default)
            .as_ref()
            .map(clone_start_state)
            .unwrap_or_default())
    }

    fn get_core_tx_record(
        &self,
        _wallet_id: WalletId,
        txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        self.get_core_tx_record_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(kind) = *lock_unpoisoned(&self.read_error_kind) {
            return Err(PersistenceError::backend_with_kind(
                kind,
                "simulated tx-record read failure",
            ));
        }
        if lock_unpoisoned(&self.permanently_unreadable).contains(txid) {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Fatal,
                "simulated permanently unreadable tx record",
            ));
        }
        if lock_unpoisoned(&self.listed_but_unavailable).contains(txid) {
            return Ok(None);
        }
        Ok(lock_unpoisoned(&self.records).get(txid).cloned())
    }

    fn list_wallet_core_txids(
        &self,
        _wallet_id: WalletId,
    ) -> Result<Option<Vec<ListedCoreTxid>>, PersistenceError> {
        self.list_wallet_core_txids_calls
            .fetch_add(1, Ordering::SeqCst);
        if *lock_unpoisoned(&self.enumeration_unsupported) {
            return Ok(None);
        }
        let not_funded = lock_unpoisoned(&self.not_wallet_funded);
        let unavailable = lock_unpoisoned(&self.listed_but_unavailable);
        let listed: BTreeSet<Txid> = lock_unpoisoned(&self.records)
            .keys()
            .copied()
            .chain(unavailable.iter().copied())
            .collect();
        Ok(Some(
            listed
                .into_iter()
                .map(|txid| ListedCoreTxid {
                    txid,
                    spends_wallet_input: !not_funded.contains(&txid),
                })
                .collect(),
        ))
    }
}

// ---------------------------------------------------------------------------
// SeedSigner for Core transaction signing
// ---------------------------------------------------------------------------

pub(super) struct SeedSigner {
    wallet: Wallet,
}

impl SeedSigner {
    pub(super) fn new(seed: [u8; 64], network: Network) -> Self {
        Self {
            wallet: Wallet::from_seed_bytes(seed, network, WalletAccountCreationOptions::None)
                .expect("seed wallet"),
        }
    }
}

#[async_trait::async_trait]
impl key_wallet::signer::Signer for SeedSigner {
    type Error = String;

    fn supported_methods(&self) -> &[key_wallet::signer::SignerMethod] {
        &[key_wallet::signer::SignerMethod::Digest]
    }

    async fn sign_ecdsa(
        &self,
        path: &DerivationPath,
        sighash: [u8; 32],
    ) -> Result<
        (
            dashcore::crypto::ecdsa::EcdsaSignature,
            dashcore::crypto::ecdsa::EcdsaPublicKey,
        ),
        String,
    > {
        let xprv = self
            .wallet
            .derive_extended_private_key(path)
            .map_err(|e| e.to_string())?;
        let sig = xprv
            .private_key
            .sign_recoverable(&sighash)
            .signature()
            .map_err(|e| e.to_string())?;
        Ok((sig, xprv.private_key.public_key()))
    }

    async fn public_key(
        &self,
        path: &DerivationPath,
    ) -> Result<dashcore::crypto::ecdsa::EcdsaPublicKey, String> {
        let xprv = self
            .wallet
            .derive_extended_private_key(path)
            .map_err(|e| e.to_string())?;
        Ok(xprv.private_key.public_key())
    }
}

#[async_trait::async_trait]
impl key_wallet::signer::ExtendedPubKeySigner for SeedSigner {
    async fn extended_public_key(&self, path: &DerivationPath) -> Result<ExtendedPubKey, String> {
        self.wallet
            .derive_extended_public_key(path)
            .map_err(|e| e.to_string())
    }
}

// ---------------------------------------------------------------------------
// Wallet + account + UTXO + snapshot builders
// ---------------------------------------------------------------------------

pub(super) async fn make_wallet_with<P: PlatformWalletPersistence + 'static>(
    persister: Arc<P>,
) -> (Arc<PlatformWalletManager<P>>, WalletId) {
    let sdk = Arc::new(mock_testnet_sdk());
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(sdk, persister, handler));
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &test_seed(),
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("wallet creation");
    (manager, wallet.wallet_id())
}

pub(super) async fn make_wallet() -> (
    Arc<PlatformWalletManager<DashPayTestPersister>>,
    Arc<DashPayTestPersister>,
    WalletId,
) {
    let persister = Arc::new(DashPayTestPersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    (manager, persister, wallet_id)
}

pub(super) async fn reload_from(
    persister: Arc<DashPayTestPersister>,
) -> (Arc<PlatformWalletManager<DashPayTestPersister>>, WalletId) {
    let wallet_id = lock_unpoisoned(&persister.load_queue)
        .front()
        .and_then(|s| s.wallets.keys().next().copied())
        .or_else(|| {
            lock_unpoisoned(&persister.load_default)
                .as_ref()
                .and_then(|s| s.wallets.keys().next().copied())
        })
        .expect("start state has wallet_id");
    let sdk = Arc::new(mock_testnet_sdk());
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(sdk, persister, handler));
    manager.load_from_persistor().await.expect("snapshot load");
    (manager, wallet_id)
}

pub(super) fn clone_start_state(state: &ClientStartState) -> ClientStartState {
    assert!(
        state.platform_addresses.is_empty(),
        "clone_start_state only clones start states without platform_addresses"
    );
    let wallets = state
        .wallets
        .iter()
        .map(|(wid, w)| {
            (
                *wid,
                ClientWalletStartState {
                    wallet: w.wallet.clone(),
                    wallet_info: w.wallet_info.clone(),
                    identity_manager: IdentityManagerStartState {
                        out_of_wallet_identities: w
                            .identity_manager
                            .out_of_wallet_identities
                            .clone(),
                        wallet_identities: w.identity_manager.wallet_identities.clone(),
                        scan_states: w.identity_manager.scan_states.clone(),
                    },
                    unused_asset_locks: w.unused_asset_locks.clone(),
                    unconfirmed_outgoing_txs: w.unconfirmed_outgoing_txs.clone(),
                    dashpay_backfill: w.dashpay_backfill.clone(),
                    funding_issuance_floors: w.funding_issuance_floors.clone(),
                },
            )
        })
        .collect();
    ClientStartState {
        platform_addresses: BTreeMap::new(),
        wallets,
        #[cfg(feature = "shielded")]
        shielded: ShieldedSyncStartState {
            per_subwallet: state.shielded.per_subwallet.clone(),
            viewing_keys: state.shielded.viewing_keys.clone(),
        },
        retained_private_contact_scan_states: state.retained_private_contact_scan_states.clone(),
    }
}

pub(super) async fn snapshot_start_state(
    manager: &Arc<PlatformWalletManager<DashPayTestPersister>>,
    wallet_id: WalletId,
    owner: Identifier,
    persisted_synced_height: u32,
    backfill: Option<DashPayBackfillRecord>,
) -> ClientStartState {
    let wm = manager.wallet_manager.read().await;
    let wallet = wm.get_wallet(&wallet_id).expect("wallet").clone();
    let info = wm.get_wallet_info(&wallet_id).expect("info");
    let mut managed = info.core_wallet.clone();
    managed.metadata.synced_height = persisted_synced_height;
    let mut identity = info
        .identity_manager
        .managed_identity(&owner)
        .expect("owner identity")
        .clone();
    identity.dashpay_rescan_triggered_mut().clear();
    let mut identities = BTreeMap::new();
    identities.insert(0, identity);
    let mut wallet_identities = BTreeMap::new();
    wallet_identities.insert(wallet_id, identities);
    let mut wallets = BTreeMap::new();
    wallets.insert(
        wallet_id,
        ClientWalletStartState {
            wallet,
            wallet_info: managed,
            identity_manager: IdentityManagerStartState {
                wallet_identities,
                ..Default::default()
            },
            unused_asset_locks: BTreeMap::new(),
            unconfirmed_outgoing_txs: Vec::new(),
            dashpay_backfill: backfill.unwrap_or_else(|| info.dashpay_backfill.clone()),
            funding_issuance_floors: Default::default(),
        },
    );
    ClientStartState {
        wallets,
        ..Default::default()
    }
}

pub(super) async fn add_owner<P: PlatformWalletPersistence + 'static>(
    manager: &Arc<PlatformWalletManager<P>>,
    wallet_id: WalletId,
    owner_bytes: [u8; 32],
    index: u32,
) -> Identifier {
    let owner = Identifier::from(owner_bytes);
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    let iw = wallet.identity();
    let mut wm = iw.wallet_manager.write().await;
    wm.get_wallet_info_mut(&wallet_id)
        .expect("info")
        .identity_manager
        .add_identity(bare_identity(owner_bytes), index, wallet_id, &iw.persister)
        .expect("add owner");
    owner
}

pub(super) async fn establish_receival_contact<P: PlatformWalletPersistence + 'static>(
    manager: &Arc<PlatformWalletManager<P>>,
    wallet_id: WalletId,
    owner: Identifier,
    contact: Identifier,
    outgoing_height: u32,
    incoming_height: u32,
    synced_height: u32,
) {
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    let iw = wallet.identity();
    {
        let mut wm = iw.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
        if info.identity_manager.managed_identity(&owner).is_none() {
            info.identity_manager
                .add_identity(
                    bare_identity(owner.to_buffer()),
                    0,
                    wallet_id,
                    &iw.persister,
                )
                .expect("add owner");
        }
        let managed = info
            .identity_manager
            .managed_identity_mut(&owner)
            .expect("owner");
        let outgoing =
            ContactRequest::new(owner, contact, 0, 0, 0, vec![0; 96], outgoing_height, 1);
        let incoming =
            ContactRequest::new(contact, owner, 0, 0, 0, vec![0; 96], incoming_height, 2);
        managed.apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        managed.note_sent_request_core_height(contact, outgoing_height);
        managed.mark_sent_sweep_completed();
        info.core_wallet.update_synced_height(synced_height);
    }
    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .expect("register receival");
}

pub(super) async fn install_external_account<P: PlatformWalletPersistence + 'static>(
    manager: &Arc<PlatformWalletManager<P>>,
    wallet_id: WalletId,
    owner: Identifier,
    contact: Identifier,
) -> Vec<Address> {
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    let iw = wallet.identity();
    let mut wm = iw.wallet_manager.write().await;
    let (wallet, info) = wm
        .get_wallet_mut_and_info_mut(&wallet_id)
        .expect("wallet and info");
    let account_type = AccountType::DashpayExternalAccount {
        index: ChildIndex::ZERO,
        user_identity_id: owner.to_buffer(),
        friend_identity_id: contact.to_buffer(),
    };
    let account_xpub = test_receiving_xpub(&owner, &contact);
    let account = key_wallet::Account {
        parent_wallet_id: Some(wallet_id),
        account_type,
        network: Network::Testnet,
        account_xpub,
        is_watch_only: true,
    };
    let managed =
        ManagedCoreFundsAccount::from_account(&account).expect("managed external account");
    wallet
        .add_account(account_type, Some(account_xpub))
        .expect("add immutable external");
    info.core_wallet
        .accounts
        .insert_funds_bearing_account(managed)
        .expect("add managed external");
    let key = DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: owner.to_buffer(),
        friend_identity_id: contact.to_buffer(),
    };
    info.core_wallet
        .accounts
        .dashpay_external_accounts
        .get(&key)
        .expect("external account")
        .managed_account_type()
        .address_pools()
        .first()
        .expect("pool")
        .addresses()
        .values()
        .take(4)
        .map(|a| a.address.clone())
        .collect()
}

pub(super) async fn register_sender_and_external_account() -> (
    Arc<PlatformWalletManager<DashPayTestPersister>>,
    Arc<DashPayTestPersister>,
    WalletId,
    Identifier,
    Identifier,
) {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = add_owner(&manager, wallet_id, [0xAA; 32], 0).await;
    let contact = Identifier::from([0xBB; 32]);
    let encrypted = test_encrypted_xpub(&owner, &contact, [0x55; 32]);
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    wallet
        .identity()
        .dashpay()
        .register_external_contact_account(
            &owner,
            &bare_identity([0xBB; 32]),
            &encrypted,
            Zeroizing::new([0x55; 32]),
        )
        .await
        .expect("register external");
    (manager, persister, wallet_id, owner, contact)
}

pub(super) async fn fund_bip44_account_0<P: PlatformWalletPersistence + 'static>(
    manager: &Arc<PlatformWalletManager<P>>,
    wallet_id: WalletId,
    txid_byte: u8,
    value_duffs: u64,
) {
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    let mut wm = wallet.identity().wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
    let account = info
        .core_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .expect("bip44 0");
    let addr_info = account
        .managed_account_type()
        .address_pools()
        .first()
        .expect("pool")
        .addresses()
        .values()
        .next()
        .expect("address")
        .clone();
    let txid = Txid::from_slice(&[txid_byte; 32]).expect("txid");
    let outpoint = OutPoint { txid, vout: 0 };
    account.utxos.insert(
        outpoint,
        Utxo {
            outpoint,
            txout: TxOut {
                value: value_duffs,
                script_pubkey: addr_info.address.script_pubkey(),
            },
            address: addr_info.address,
            height: 100,
            is_coinbase: false,
            is_confirmed: true,
            is_instantlocked: false,
            is_locked: false,
            is_trusted: false,
        },
    );
}

pub(super) async fn plant_receival_utxo<P: PlatformWalletPersistence + 'static>(
    manager: &Arc<PlatformWalletManager<P>>,
    wallet_id: WalletId,
    owner: Identifier,
    contact: Identifier,
    txid_byte: u8,
    value_duffs: u64,
) -> String {
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    let mut wm = wallet.identity().wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
    let key = DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: owner.to_buffer(),
        friend_identity_id: contact.to_buffer(),
    };
    let account = info
        .core_wallet
        .accounts
        .dashpay_receival_accounts
        .get_mut(&key)
        .expect("receival account");
    let addr_info = account
        .managed_account_type()
        .address_pools()
        .first()
        .expect("pool")
        .addresses()
        .values()
        .next()
        .expect("address")
        .clone();
    let txid = Txid::from_slice(&[txid_byte; 32]).expect("txid");
    let outpoint = OutPoint { txid, vout: 0 };
    account.utxos.insert(
        outpoint,
        Utxo {
            outpoint,
            txout: TxOut {
                value: value_duffs,
                script_pubkey: addr_info.address.script_pubkey(),
            },
            address: addr_info.address,
            height: 100,
            is_coinbase: false,
            is_confirmed: true,
            is_instantlocked: false,
            is_locked: false,
            is_trusted: false,
        },
    );
    txid.to_string()
}

pub(super) fn with_identity_broadcaster<B: TransactionBroadcaster>(
    real: &IdentityWallet<SpvBroadcaster>,
    broadcaster: B,
) -> IdentityWallet<B> {
    IdentityWallet {
        sdk: Arc::clone(&real.sdk),
        wallet_manager: Arc::clone(&real.wallet_manager),
        wallet_id: real.wallet_id,
        asset_locks: Arc::clone(&real.asset_locks),
        persister: real.persister.clone(),
        sync_fault: Arc::clone(&real.sync_fault),
        durable_cursors: Arc::clone(&real.durable_cursors),
        generation: Arc::clone(&real.generation),
        broadcaster: Arc::new(broadcaster),
        sdk_writer: Arc::clone(&real.sdk_writer),
        document_erase_gate: Arc::clone(&real.document_erase_gate),
        dpns_operation_gate: Arc::clone(&real.dpns_operation_gate),
        dpns_sync_progress: Arc::clone(&real.dpns_sync_progress),
        #[cfg(feature = "shielded")]
        contact_shielded_addresses: real.contact_shielded_addresses.clone(),
    }
}

pub(super) fn with_shared_broadcaster(
    real: &IdentityWallet<SpvBroadcaster>,
    broadcaster: Arc<ScriptedBroadcaster>,
) -> IdentityWallet<ScriptedBroadcaster> {
    IdentityWallet {
        sdk: Arc::clone(&real.sdk),
        wallet_manager: Arc::clone(&real.wallet_manager),
        wallet_id: real.wallet_id,
        asset_locks: Arc::clone(&real.asset_locks),
        persister: real.persister.clone(),
        sync_fault: Arc::clone(&real.sync_fault),
        durable_cursors: Arc::clone(&real.durable_cursors),
        generation: Arc::clone(&real.generation),
        broadcaster,
        sdk_writer: Arc::clone(&real.sdk_writer),
        document_erase_gate: Arc::clone(&real.document_erase_gate),
        dpns_operation_gate: Arc::clone(&real.dpns_operation_gate),
        dpns_sync_progress: Arc::clone(&real.dpns_sync_progress),
        #[cfg(feature = "shielded")]
        contact_shielded_addresses: real.contact_shielded_addresses.clone(),
    }
}

pub(super) fn core_with<Bc: TransactionBroadcaster>(
    real: &CoreWallet<SpvBroadcaster>,
    broadcaster: Bc,
) -> CoreWallet<Bc> {
    CoreWallet::new(
        Arc::clone(&real.sdk),
        Arc::clone(&real.wallet_manager),
        real.wallet_id,
        Arc::new(broadcaster),
        Arc::clone(real.generation()),
    )
}

pub(super) fn core_with_shared(
    real: &CoreWallet<SpvBroadcaster>,
    broadcaster: Arc<ScriptedBroadcaster>,
) -> CoreWallet<ScriptedBroadcaster> {
    CoreWallet::new(
        Arc::clone(&real.sdk),
        Arc::clone(&real.wallet_manager),
        real.wallet_id,
        broadcaster,
        Arc::clone(real.generation()),
    )
}

pub(super) async fn external_used_indices<P: PlatformWalletPersistence + 'static>(
    manager: &Arc<PlatformWalletManager<P>>,
    wallet_id: WalletId,
    owner_id: Identifier,
    contact_id: Identifier,
) -> Vec<u32> {
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    let wm = wallet.identity().wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).expect("info");
    let account = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get(&DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner_id.to_buffer(),
            friend_identity_id: contact_id.to_buffer(),
        })
        .expect("external account");
    let mut used: Vec<u32> = account
        .managed_account_type()
        .address_pools()
        .first()
        .expect("pool")
        .addresses()
        .values()
        .filter(|i| i.is_used())
        .map(|i| i.index)
        .collect();
    used.sort_unstable();
    used
}

pub(super) async fn external_available_indices<P: PlatformWalletPersistence + 'static>(
    manager: &Arc<PlatformWalletManager<P>>,
    wallet_id: WalletId,
    owner_id: Identifier,
    contact_id: Identifier,
) -> Vec<u32> {
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    let wm = wallet.identity().wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).expect("info");
    let account = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get(&DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner_id.to_buffer(),
            friend_identity_id: contact_id.to_buffer(),
        })
        .expect("external account");
    let mut avail: Vec<u32> = account
        .managed_account_type()
        .address_pools()
        .first()
        .expect("pool")
        .addresses()
        .values()
        .filter(|i| i.is_available())
        .map(|i| i.index)
        .collect();
    avail.sort_unstable();
    avail
}

pub(super) fn tx_record_with_outputs(
    seed: u8,
    context: TransactionContext,
    outputs: Vec<(Address, u64, OutputRole)>,
    include_output_details: bool,
) -> TransactionRecord {
    let tx = Transaction {
        version: 2,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: OutPoint::new(Txid::from([seed; 32]), 0),
            ..Default::default()
        }],
        output: outputs
            .iter()
            .map(|(address, value, _)| TxOut {
                value: *value,
                script_pubkey: address.script_pubkey(),
            })
            .collect(),
        special_transaction_payload: None,
    };
    let output_details = if include_output_details {
        outputs
            .into_iter()
            .enumerate()
            .map(|(index, (address, value, role))| OutputDetail {
                index: index as u32,
                role,
                address: Some(address),
                value,
            })
            .collect()
    } else {
        Vec::new()
    };
    TransactionRecord::new(
        tx,
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        context,
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        output_details,
        0,
    )
}

pub(super) async fn plant_external_paid_record<P: PlatformWalletPersistence + 'static>(
    manager: &Arc<PlatformWalletManager<P>>,
    wallet_id: WalletId,
    owner: Identifier,
    contact: Identifier,
    seed: u8,
    script: ScriptBuf,
) {
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    let mut wm = wallet.identity().wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
    let key = DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: owner.to_buffer(),
        friend_identity_id: contact.to_buffer(),
    };
    let account = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get_mut(&key)
        .expect("external account");
    let tx = Transaction {
        version: 2,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: OutPoint::new(Txid::from([seed; 32]), 0),
            ..Default::default()
        }],
        output: vec![TxOut {
            value: 50_000,
            script_pubkey: script,
        }],
        special_transaction_payload: None,
    };
    let rec = TransactionRecord::new(
        tx,
        AccountType::DashpayExternalAccount {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        },
        TransactionContext::Mempool,
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        0,
    );
    account.transactions_mut().insert(rec.txid, rec);
}

pub(super) fn payment_script(tx: &Transaction, amount_duffs: u64) -> ScriptBuf {
    let mut paying = tx
        .output
        .iter()
        .filter(|output| output.value == amount_duffs);
    let output = paying.next().expect("the payment output");
    assert!(paying.next().is_none(), "the amount picks one output");
    output.script_pubkey.clone()
}

pub(super) async fn observe_foreign_payment_then_evict<P: PlatformWalletPersistence + 'static>(
    manager: &Arc<PlatformWalletManager<P>>,
    wallet_id: WalletId,
    owner_id: Identifier,
    contact_id: Identifier,
    address: &Address,
    txid_byte: u8,
) {
    use key_wallet::transaction_checking::{BlockInfo, WalletTransactionChecker};

    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    let mut wm = wallet.identity().wallet_manager.write().await;
    let (core_wallet, info) = wm
        .get_wallet_mut_and_info_mut(&wallet_id)
        .expect("wallet and info");
    let tx = Transaction {
        version: 2,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: OutPoint::new(Txid::from_slice(&[txid_byte; 32]).expect("txid"), 0),
            ..Default::default()
        }],
        output: vec![TxOut {
            value: 30_000,
            script_pubkey: address.script_pubkey(),
        }],
        special_transaction_payload: None,
    };
    let result = info
        .core_wallet
        .check_core_transaction(
            &tx,
            TransactionContext::InChainLockedBlock(BlockInfo::new(
                200,
                dashcore::BlockHash::all_zeros(),
                1_700_000_000,
            )),
            core_wallet,
            true,
            true,
        )
        .await;
    assert!(result.is_relevant, "payment to contact address is relevant");
    let account = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get_mut(&DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner_id.to_buffer(),
            friend_identity_id: contact_id.to_buffer(),
        })
        .expect("external account");
    account.transactions_mut().clear();
}
