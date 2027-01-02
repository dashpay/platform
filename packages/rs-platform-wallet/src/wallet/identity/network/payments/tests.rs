//! Receiver-side payment persistence tests.

use crate::{
    test_support::{
        prelude::*, GatedPersister, NoopTestEventHandler as NoopEventHandler,
        RecordingPersister as SharedRecordingPersister, UnansweredBroadcaster, WalletSigner,
    },
    wallet::identity::{
        crypto::dip14::{derive_contact_xpub, ContactXpubData},
        network::{
            contact_requests::external_account_needs_rebuild, contacts::ExternalAccountRegistration,
        },
        types::dashpay::payment::{PaymentEntry, PaymentStatus},
    },
};
use dashcore::{ephemerealdata::instant_lock::InstantLock, BlockHash};
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use key_wallet::{
    managed_account::{
        address_pool::AddressPoolType,
        transaction_record::{OutputRole, TransactionRecord},
        ManagedCoreFundsAccount,
    },
    Seed, WalletCoreBalance,
};
use key_wallet_manager::WalletEvent;
use std::sync::Mutex;

use key_wallet::account::account_collection::DashpayAccountKey;

use super::super::contact_requests::{ingest_sent_sweep, tear_down_stale_external_accounts};
use super::super::prepared_payment::reserve_address;
use super::contact_external_account;
use crate::{
    broadcaster::{SpvBroadcaster, TransactionBroadcaster},
    changeset::{
        core_bridge::sent_payment_verdicts, traits::ListedCoreTxid, AccountAddressPoolEntry,
        ChainTruncation, CommitQueue, DurableCursor, WalletCommits,
    },
    manager::restore_account_address_pools,
    wallet::identity::{
        network::{DashPayView, SeedCryptoProvider},
        ContactRequest, EstablishedContact, IdentityWallet,
    },
    wallet::persister::WalletPersister,
    CoreWallet, PaymentDelivery, PreparedDashPayPayment,
};
use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;

async fn rescan(wallet: &PlatformWallet) -> Option<u32> {
    wallet
        .identity()
        .dashpay()
        .reconcile_dashpay_rescan()
        .await
        .unwrap()
}

async fn reconcile_history(wallet: &IdentityWallet) -> usize {
    wallet
        .dashpay()
        .reconcile_sent_payments_from_tx_history()
        .await
        .unwrap()
}

struct History {
    manager: Arc<PlatformWalletManager<RecordStorePersister>>,
    persister: Arc<RecordStorePersister>,
    wallet: Arc<PlatformWallet>,
    wallet_id: WalletId,
    owner: Identifier,
    contact: Identifier,
    writer: WalletPersister,
}

impl History {
    async fn install_account(&self) -> Vec<dashcore::Address> {
        install_external_account(&self.manager, self.wallet_id, self.owner, self.contact).await
    }

    fn store(&self, record: key_wallet::managed_account::transaction_record::TransactionRecord) {
        self.persister
            .records
            .lock()
            .unwrap()
            .insert(record.txid, record);
    }

    async fn new() -> Self {
        let persister = Arc::new(RecordStorePersister::default());
        let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
        let owner = identifier(0xAA);
        let contact = identifier(0xBB);

        let wallet = manager.registered_wallet(&wallet_id).await;
        let iw = wallet.identity();
        let p = fixtures::writer(wallet_id, &persister);
        {
            let mut wm = iw.core.wallet_manager.write().await;
            let info = wm.info_mut(&wallet_id);
            info.add_owner(identifier(0xAA), wallet_id, &p);
        }

        Self {
            manager,
            persister,
            wallet,
            wallet_id,
            owner,
            contact,
            writer: p,
        }
    }
}

struct FundedSender {
    manager: Arc<PlatformWalletManager<RecordingPersister>>,
    persister: Arc<RecordingPersister>,
    wallet: Arc<PlatformWallet>,
    wallet_id: WalletId,
    owner_id: Identifier,
    contact_id: Identifier,
    signer: WalletSigner,
    provider: SeedCryptoProvider,
}

impl FundedSender {
    async fn new(coin: u8) -> Self {
        let (manager, persister, wallet_id, owner_id, contact_id) =
            register_sender_and_external_account().await;
        let wallet = manager.registered_wallet(&wallet_id).await;
        fund_bip44_account_0(&manager, wallet_id, coin, 120_000).await;
        let (signer, provider) = test_signer_and_provider();
        Self {
            manager,
            persister,
            wallet,
            wallet_id,
            owner_id,
            contact_id,
            signer,
            provider,
        }
    }

    async fn prepare<B: TransactionBroadcaster>(
        &self,
        core: &CoreWallet<B>,
        amount: u64,
    ) -> WalletResult<PreparedDashPayPayment<B>> {
        prepare(
            self.wallet.identity(),
            core,
            self.owner_id,
            self.contact_id,
            amount,
            &self.signer,
            &self.provider,
        )
        .await
    }

    async fn used_indices(&self) -> Vec<u32> {
        external_used_indices(
            &self.manager,
            self.wallet_id,
            self.owner_id,
            self.contact_id,
        )
        .await
    }

    fn stored_snapshots(&self) -> usize {
        persisted_external_pool_snapshots(&self.persister)
    }
}

async fn prepare<B: TransactionBroadcaster, C: TransactionBroadcaster>(
    wallet: &IdentityWallet<B>,
    core: &CoreWallet<C>,
    owner: Identifier,
    contact: Identifier,
    amount: u64,
    signer: &WalletSigner,
    provider: &SeedCryptoProvider,
) -> WalletResult<PreparedDashPayPayment<C>> {
    wallet
        .dashpay()
        .prepare_payment(core, &owner, &contact, amount, None, signer, provider)
        .await
}

fn account_key(owner: Identifier, contact: Identifier) -> DashpayAccountKey {
    DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: owner.to_buffer(),
        friend_identity_id: contact.to_buffer(),
    }
}

const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon about";

/// Persister that records every store round so tests can assert on
/// exactly what would reach the host (SwiftData) for a given flow.
#[derive(Default)]
struct RecordingPersister {
    stores: Mutex<Vec<(WalletId, PlatformWalletChangeSet)>>,
    fail_stores: Mutex<bool>,
    refuse_stores: Mutex<bool>,
    refused_attempts: std::sync::atomic::AtomicUsize,
    panic_next_store: Mutex<bool>,
    non_atomic: Mutex<bool>,
    no_account_writer: Mutex<bool>,
    partial_rounds: Mutex<bool>,
    reject_account_rounds: Mutex<bool>,
    account_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    gate_entered: std::sync::atomic::AtomicBool,
    fail_payment_records: Mutex<bool>,
    core_records: Mutex<BTreeMap<dashcore::Txid, TransactionRecord>>,
    lists_core_records: Mutex<bool>,
}

impl PlatformWalletPersistence for RecordingPersister {
    fn stores_dashpay_backfill(&self) -> bool {
        true
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        use crate::changeset::PersistenceCapabilities as C;
        let atomic = if *self.non_atomic.lock().unwrap() {
            C::NONE
        } else {
            C::ATOMIC_CHANGESETS
        };
        let accounts = if *self.no_account_writer.lock().unwrap() {
            C::NONE
        } else {
            C::ACCOUNT_ADDRESS_POOLS
        };
        atomic.union(accounts)
    }

    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if *self.fail_stores.lock().unwrap()
            || (*self.fail_payment_records.lock().unwrap()
                && changeset.dashpay_payments_overlay.is_some())
        {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Transient,
                "injected store failure",
            ));
        }
        if *self.refuse_stores.lock().unwrap() {
            self.refused_attempts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return Err(PersistenceError::backend("injected store refusal"));
        }
        if std::mem::take(&mut *self.panic_next_store.lock().unwrap()) {
            panic!("recording persister: injected store panic");
        }
        if !changeset.account_registrations.is_empty() {
            let gate = self.account_gate.lock().unwrap().take();
            if let Some(gate) = gate {
                self.gate_entered
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = gate.recv();
            }
        }
        if *self.reject_account_rounds.lock().unwrap()
            && !changeset.account_registrations.is_empty()
        {
            let kept = PlatformWalletChangeSet {
                contacts: changeset.contacts,
                ..PlatformWalletChangeSet::default()
            };
            self.stores.lock().unwrap().push((wallet_id, kept));
            return Err(PersistenceError::backend("injected account write failure"));
        }
        if *self.partial_rounds.lock().unwrap()
            && changeset.dashpay_backfill.is_some()
            && changeset
                .core
                .as_ref()
                .is_some_and(|core| core.synced_height.is_some())
        {
            let kept = PlatformWalletChangeSet {
                dashpay_backfill: changeset.dashpay_backfill,
                ..PlatformWalletChangeSet::default()
            };
            self.stores.lock().unwrap().push((wallet_id, kept));
            return Err(PersistenceError::backend("injected cursor write failure"));
        }
        self.stores.lock().unwrap().push((wallet_id, changeset));
        Ok(())
    }

    noop_persistence!(load);

    fn get_core_tx_record(
        &self,
        _wallet_id: WalletId,
        txid: &dashcore::Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        Ok(self.core_records.lock().unwrap().get(txid).cloned())
    }

    fn list_wallet_core_txids(
        &self,
        _wallet_id: WalletId,
    ) -> Result<Option<Vec<ListedCoreTxid>>, PersistenceError> {
        let records = self.core_records.lock().unwrap();
        Ok(self.lists_core_records.lock().unwrap().then(|| {
            records
                .keys()
                .map(|txid| ListedCoreTxid {
                    txid: *txid,
                    spends_wallet_input: true,
                })
                .collect()
        }))
    }
}

/// Persister that answers `get_core_tx_record` from a configurable in-memory map, so a test can
/// stage the persisted core transaction state the sent-payment reconcile reads. `store` is a
/// no-op (unless a store-failure budget is armed); `load` returns the default state.
#[derive(Default)]
struct RecordStorePersister {
    records: Mutex<
        BTreeMap<
            dashcore::Txid,
            key_wallet::managed_account::transaction_record::TransactionRecord,
        >,
    >,
    read_error_kind: Mutex<Option<PersistenceErrorKind>>,
    permanently_unreadable: Mutex<BTreeSet<dashcore::Txid>>,
    listed_but_unavailable: Mutex<BTreeSet<dashcore::Txid>>,
    not_wallet_funded: Mutex<BTreeSet<dashcore::Txid>>,
    allow_stores_then_fail: Mutex<Option<usize>>,
    enumeration_unsupported: Mutex<bool>,
    store_failure_kind: Mutex<Option<PersistenceErrorKind>>,
    list_wallet_core_txids_calls: Mutex<usize>,
    get_core_tx_record_calls: Mutex<usize>,
    during_next_record_read: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl PlatformWalletPersistence for RecordStorePersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        let mut budget = self.allow_stores_then_fail.lock().unwrap();
        match budget.as_mut() {
            Some(0) => Err(PersistenceError::backend_with_kind(
                self.store_failure_kind
                    .lock()
                    .unwrap()
                    .unwrap_or(PersistenceErrorKind::Fatal),
                "injected store failure",
            )),
            Some(remaining) => {
                *remaining -= 1;
                Ok(())
            }
            None => Ok(()),
        }
    }
    noop_persistence!(load);
    fn get_core_tx_record(
        &self,
        _wallet_id: WalletId,
        txid: &dashcore::Txid,
    ) -> Result<
        Option<key_wallet::managed_account::transaction_record::TransactionRecord>,
        PersistenceError,
    > {
        *self.get_core_tx_record_calls.lock().unwrap() += 1;
        if let Some(meanwhile) = self.during_next_record_read.lock().unwrap().take() {
            meanwhile();
        }
        if let Some(kind) = *self.read_error_kind.lock().unwrap() {
            return Err(PersistenceError::backend_with_kind(
                kind,
                "simulated tx-record read failure",
            ));
        }
        if self.permanently_unreadable.lock().unwrap().contains(txid) {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Fatal,
                "simulated permanently unreadable tx record",
            ));
        }
        if self.listed_but_unavailable.lock().unwrap().contains(txid) {
            return Ok(None);
        }
        Ok(self.records.lock().unwrap().get(txid).cloned())
    }

    fn list_wallet_core_txids(
        &self,
        _wallet_id: WalletId,
    ) -> Result<Option<Vec<crate::changeset::traits::ListedCoreTxid>>, PersistenceError> {
        *self.list_wallet_core_txids_calls.lock().unwrap() += 1;
        if *self.enumeration_unsupported.lock().unwrap() {
            return Ok(None);
        }
        let not_funded = self.not_wallet_funded.lock().unwrap();
        let unavailable = self.listed_but_unavailable.lock().unwrap();
        let listed: BTreeSet<dashcore::Txid> = self
            .records
            .lock()
            .unwrap()
            .keys()
            .copied()
            .chain(unavailable.iter().copied())
            .collect();
        Ok(Some(
            listed
                .into_iter()
                .map(|txid| crate::changeset::traits::ListedCoreTxid {
                    txid,
                    spends_wallet_input: !not_funded.contains(&txid),
                })
                .collect(),
        ))
    }
}

fn seed_signer(seed: [u8; 64]) -> WalletSigner {
    WalletSigner::for_wallet(
        key_wallet::wallet::Wallet::from_seed(
            Seed::new(seed),
            Network::Testnet,
            WalletAccountCreationOptions::None,
        )
        .unwrap(),
    )
}

async fn make_wallet_with<P: PlatformWalletPersistence + 'static>(
    persister: Arc<P>,
) -> (Arc<PlatformWalletManager<P>>, WalletId) {
    let sdk = fixtures::mock_sdk();
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        handler,
    ));
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    let seed = mnemonic.to_seed("");
    let wallet = manager.seeded_wallet(Network::Testnet, &seed).await;
    let wallet_id = wallet.wallet_id();
    (manager, wallet_id)
}

async fn make_wallet() -> (
    Arc<PlatformWalletManager<RecordingPersister>>,
    Arc<RecordingPersister>,
    WalletId,
) {
    let persister = Arc::new(RecordingPersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    (manager, persister, wallet_id)
}

async fn payment_pair() -> (
    Arc<PlatformWalletManager<RecordingPersister>>,
    Arc<RecordingPersister>,
    WalletId,
    Identifier,
    Identifier,
) {
    let (manager, persister, wallet_id) = make_wallet().await;
    (
        manager,
        persister,
        wallet_id,
        identifier(0xAA),
        identifier(0xBB),
    )
}

fn test_receiving_xpub(
    owner: &Identifier,
    contact: &Identifier,
) -> key_wallet::bip32::ExtendedPubKey {
    contact_keys(owner, contact).xpub
}

fn contact_keys(owner: &Identifier, contact: &Identifier) -> ContactXpubData {
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let wallet = key_wallet::wallet::Wallet::from_seed(
        Seed::new(*seed),
        Network::Testnet,
        WalletAccountCreationOptions::None,
    )
    .unwrap();
    derive_contact_xpub(&wallet, Network::Testnet, 0, owner, contact).unwrap()
}

fn identity_with_key(
    id_bytes: [u8; 32],
    key_id: u32,
    key_type: KeyType,
    purpose: Purpose,
) -> Identity {
    use dpp::identity::{IdentityPublicKey, SecurityLevel};
    let data = EcdsaSecretKey::from_bytes(&[0x37u8; 32])
        .unwrap()
        .public_key()
        .to_compressed()
        .to_vec();
    fixtures::identity(
        Identifier::from(id_bytes),
        [(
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
    )
}

fn bare_identity(id_bytes: [u8; 32]) -> Identity {
    fixtures::identity(Identifier::from(id_bytes), BTreeMap::new())
}

async fn plant_receival_utxo(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
    owner: Identifier,
    contact: Identifier,
    txid_byte: u8,
    value_duffs: u64,
) -> String {
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let mut wm = iw.core.wallet_manager.write().await;
    let info = wm.info_mut(&wallet_id);
    let key = account_key(owner, contact);
    let account = info
        .core_wallet
        .accounts
        .dashpay_receival_accounts
        .get_mut(&key)
        .unwrap();
    let address_info = {
        account
            .managed_account_type()
            .address_pools()
            .first()
            .unwrap()
            .addresses()
            .values()
            .next()
            .expect("pool has at least one derived address")
            .clone()
    };
    let txid = dashcore::Txid::from_slice(&[txid_byte; 32]).unwrap();
    let outpoint = dashcore::OutPoint { txid, vout: 0 };
    account.utxos.insert(
        outpoint,
        key_wallet::Utxo {
            outpoint,
            txout: dashcore::TxOut {
                value: value_duffs,
                script_pubkey: address_info.address.script_pubkey(),
            },
            address: address_info.address.clone(),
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

async fn install_external_account<P: PlatformWalletPersistence + 'static>(
    manager: &Arc<PlatformWalletManager<P>>,
    wallet_id: WalletId,
    owner: Identifier,
    contact: Identifier,
) -> Vec<dashcore::Address> {
    use key_wallet::managed_account::ManagedCoreFundsAccount;

    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let mut wm = iw.core.wallet_manager.write().await;
    let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();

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
    let managed = ManagedCoreFundsAccount::from_account(&account).unwrap();

    wallet
        .add_account(account_type, Some(account_xpub))
        .unwrap();
    info.core_wallet
        .accounts
        .insert_funds_bearing_account(managed)
        .unwrap();

    let key = account_key(owner, contact);
    let account = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get(&key)
        .unwrap();
    account
        .managed_account_type()
        .address_pools()
        .first()
        .unwrap()
        .addresses()
        .values()
        .take(2)
        .map(|info| info.address.clone())
        .collect()
}

async fn first_standard_wallet_address(
    manager: &Arc<PlatformWalletManager<RecordStorePersister>>,
    wallet_id: WalletId,
) -> dashcore::Address {
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    info.core_wallet
        .accounts
        .standard_bip44_accounts
        .get(&ChildIndex::ZERO)
        .unwrap()
        .managed_account_type()
        .address_pools()
        .first()
        .unwrap()
        .addresses()
        .values()
        .next()
        .unwrap()
        .address
        .clone()
}

fn tx_record_with_outputs(
    context: TransactionContext,
    outputs: Vec<(
        dashcore::Address,
        u64,
        key_wallet::managed_account::transaction_record::OutputRole,
    )>,
) -> key_wallet::managed_account::transaction_record::TransactionRecord {
    use dashcore::{OutPoint, TxIn, TxOut, Txid};

    use key_wallet::managed_account::transaction_record::{
        OutputDetail, TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::TransactionType;

    let tx = fixtures::transaction(
        2,
        vec![TxIn {
            previous_output: OutPoint::new(Txid::from([0x91; 32]), 0),
            ..Default::default()
        }],
        outputs
            .iter()
            .map(|(address, value, _)| TxOut {
                value: *value,
                script_pubkey: address.script_pubkey(),
            })
            .collect(),
    );
    let output_details = outputs
        .into_iter()
        .enumerate()
        .map(|(index, (address, value, role))| OutputDetail {
            index: index as u32,
            role,
            address: Some(address),
            value,
        })
        .collect();
    TransactionRecord::new(
        tx,
        fixtures::BIP44,
        context,
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        output_details,
        0,
    )
}

#[tokio::test]
async fn should_backfill_sent_only_contact_after_historical_scan() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let p = fixtures::writer(wallet_id, &persister);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(identifier(0xAA), wallet_id, &p);
        info.managed_mut(&owner)
            .add_sent_contact_request(fixtures::request(owner, contact, 200, 0), &p)
            .unwrap();
        info.core_wallet.update_synced_height(1000);
    }
    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    iw.dashpay().reconcile_dashpay_rescan().await.unwrap();
    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    assert!(info
        .managed(&owner)
        .dashpay()
        .established_contacts()
        .is_empty());
    assert!(
        info.core_wallet.synced_height() <= 200,
        "must scan historical payments after our sent request at 200; cursor stayed at {}",
        info.core_wallet.synced_height()
    );
}

#[tokio::test]
async fn register_contact_account_persists_account_registration() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;

    {
        let wallet = manager.registered_wallet(&wallet_id).await;
        let iw = wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(owner, wallet_id, &fixtures::writer(wallet_id, &persister));
        info.managed_mut(&owner)
            .apply_sent_contact_request(fixtures::request(owner, contact, 100, 0));
        info.core_wallet.update_synced_height(1_000);
    }

    persister.stores.lock().unwrap().clear();

    {
        let wallet = manager.registered_wallet(&wallet_id).await;
        wallet
            .test_dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .unwrap();
    }

    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    manager
        .registered_wallet(&wallet_id)
        .await
        .test_dashpay()
        .reconcile_dashpay_rescan()
        .await
        .unwrap();
    {
        let wallet = manager.registered_wallet(&wallet_id).await;
        let wm = wallet.identity().core.wallet_manager.read().await;
        assert_eq!(wm.info(&wallet_id).account_generation(), 2);
        assert_eq!(wm.info(&wallet_id).synced_height(), 100);
    }

    {
        let stores = persister.stores.lock().unwrap();
        let registered = stores.iter().any(|(_, cs)| {
            cs.account_registrations.iter().any(|entry| {
                matches!(
                    entry.account_type,
                    key_wallet::account::AccountType::DashpayReceivingFunds {
                        user_identity_id,
                        friend_identity_id,
                        ..
                    } if user_identity_id == owner.to_buffer()
                        && friend_identity_id == contact.to_buffer()
                )
            })
        });
        assert!(registered);
    }

    persister.stores.lock().unwrap().clear();
    set_synced_height(&manager, wallet_id, 800).await;
    {
        let wallet = manager.registered_wallet(&wallet_id).await;
        wallet
            .test_dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .unwrap();
    }
    {
        let stores = persister.stores.lock().unwrap();
        assert!(stores
            .iter()
            .all(|(_, cs)| cs.account_registrations.is_empty()));
    }
    let wallet = manager.registered_wallet(&wallet_id).await;
    let wm = wallet.identity().core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    assert_eq!(info.account_generation(), 2);
    assert_eq!(info.synced_height(), 800);
}

#[tokio::test]
async fn should_preserve_deeper_scan_and_fall_back_when_request_checkpoint_unknown() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let pending = identifier(0xB1);
    let unknown = identifier(0xB2);
    let rotated = identifier(0xB3);
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(owner, wallet_id, &fixtures::writer(wallet_id, &persister));
        info.managed_mut(&owner)
            .apply_sent_contact_request(fixtures::request(owner, pending, 200, 0));
        info.core_wallet.update_synced_height(50);
    }

    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    iw.dashpay()
        .register_contact_account(&owner, &pending, 0, test_receiving_xpub(&owner, &pending))
        .await
        .unwrap();
    iw.dashpay().reconcile_dashpay_rescan().await.unwrap();
    assert_eq!(synced_height(&manager, wallet_id).await, 50);

    set_synced_height(&manager, wallet_id, 1_000).await;
    iw.dashpay()
        .register_contact_account(&owner, &unknown, 0, test_receiving_xpub(&owner, &unknown))
        .await
        .unwrap();
    iw.dashpay().reconcile_dashpay_rescan().await.unwrap();
    assert_eq!(synced_height(&manager, wallet_id).await, 0);

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.managed_mut(&owner)
            .apply_sent_contact_request(ContactRequest::new(
                owner,
                rotated,
                0,
                0,
                1 << ACCOUNT_REFERENCE_VERSION_SHIFT,
                vec![0; 96],
                900,
                0,
            ));
        info.core_wallet.update_synced_height(1_000);
    }
    iw.dashpay()
        .register_contact_account(&owner, &rotated, 0, test_receiving_xpub(&owner, &rotated))
        .await
        .unwrap();
    iw.dashpay().reconcile_dashpay_rescan().await.unwrap();
    assert_eq!(synced_height(&manager, wallet_id).await, 0);
}

#[tokio::test]
async fn reconcile_records_received_payments_from_receival_utxos() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;

    {
        let wallet = manager.registered_wallet(&wallet_id).await;
        let iw = wallet.identity();
        iw.dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .unwrap();
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(
            identifier(0xAA),
            wallet_id,
            &fixtures::writer(wallet_id, &persister),
        );
    }

    let txid = plant_receival_utxo(&manager, wallet_id, owner, contact, 0x07, 1_000_000).await;

    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();

    let recorded = iw.dashpay().reconcile_incoming_payments().await.unwrap();
    assert_eq!(recorded, 1);

    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        let managed = info.managed(&owner);
        let entry = managed.dashpay().payments.get(&txid).unwrap();
        assert_eq!(entry.counterparty_id, contact);
        assert_eq!(entry.amount_duffs, 1_000_000);
        assert_eq!(
            entry.direction,
            super::super::super::types::dashpay::payment::PaymentDirection::Received
        );
    }

    let recorded_again = iw.dashpay().reconcile_incoming_payments().await.unwrap();
    assert_eq!(recorded_again, 0);
}

#[tokio::test]
async fn reconcile_does_not_clobber_existing_entry_for_same_txid() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;

    {
        let wallet = manager.registered_wallet(&wallet_id).await;
        let iw = wallet.identity();
        iw.dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .unwrap();
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(
            identifier(0xAA),
            wallet_id,
            &fixtures::writer(wallet_id, &persister),
        );
    }

    let txid = plant_receival_utxo(&manager, wallet_id, owner, contact, 0x09, 500_000).await;

    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();

    let preexisting = crate::wallet::identity::types::dashpay::payment::PaymentEntry::new_sent(
        contact, 123, None,
    );
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        let managed = info.managed_mut(&owner);
        managed
            .record_dashpay_payment(
                txid.clone(),
                preexisting.clone(),
                &fixtures::writer(wallet_id, &persister),
            )
            .unwrap();
    }

    let recorded = iw.dashpay().reconcile_incoming_payments().await.unwrap();
    assert_eq!(recorded, 0);

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    let managed = info.managed(&owner);
    assert_eq!(managed.dashpay().payments.get(&txid), Some(&preexisting));
}

#[tokio::test]
async fn record_received_payment_totals_dedups_by_txid() {
    use crate::wallet::identity::types::dashpay::payment::{PaymentDirection, PaymentEntry};

    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;

    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let wp = fixtures::writer(wallet_id, &persister);

    let existing_txid = "aa".repeat(32);
    let fresh_txid = "bb".repeat(32);

    let mut wm = iw.core.wallet_manager.write().await;
    let info = wm.info_mut(&wallet_id);
    info.add_owner(identifier(0xAA), wallet_id, &wp);

    let preexisting = PaymentEntry::new_sent(contact, 123, None);
    info.managed_mut(&owner)
        .record_dashpay_payment(existing_txid.clone(), preexisting.clone(), &wp)
        .unwrap();

    let recorded = super::record_received_payment_totals(
        info,
        &wp,
        vec![
            (owner, contact, existing_txid.clone(), 500_000),
            (owner, contact, fresh_txid.clone(), 700_000),
        ],
        "test",
    );
    assert_eq!(recorded, 1);

    let managed = info.managed(&owner);
    assert_eq!(
        managed.dashpay().payments.get(&existing_txid),
        Some(&preexisting)
    );
    let fresh = managed.dashpay().payments.get(&fresh_txid).unwrap();
    assert_eq!(fresh.direction, PaymentDirection::Received);
    assert_eq!(fresh.amount_duffs, 700_000);
}

#[tokio::test]
async fn should_not_read_or_change_contacts_through_a_replaced_wallet() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    let old = manager.registered_wallet(&wallet_id).await;
    manager.remove_wallet(&wallet_id).await.unwrap();
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let current = manager.seeded_wallet(Network::Testnet, &seed).await;
    assert_eq!(current.wallet_id(), wallet_id);
    let writer = fixtures::writer(wallet_id, &persister);
    current
        .state_mut()
        .await
        .add_owner(owner, wallet_id, &writer);

    let writes = || persister.stores.lock().unwrap().len();
    let before = writes();
    assert_matches!(
        old.core().read_info().await,
        Err(PlatformWalletError::WalletNotFound(_))
    );
    assert_matches!(
        old.test_dashpay()
            .ignore_contact_sender(&owner, &contact)
            .await,
        Err(PlatformWalletError::WalletNotFound(_))
    );
    assert!(!current
        .state()
        .await
        .managed(&owner)
        .is_sender_ignored(&contact));
    assert_eq!(writes(), before);

    current
        .test_dashpay()
        .ignore_contact_sender(&owner, &contact)
        .await
        .unwrap();
    let after = writes();
    assert!(after > before);
    assert_matches!(
        old.test_dashpay()
            .unignore_contact_sender(&owner, &contact)
            .await,
        Err(PlatformWalletError::WalletNotFound(_))
    );
    assert!(current
        .state()
        .await
        .managed(&owner)
        .is_sender_ignored(&contact));
    assert_eq!(writes(), after);
}

/// An auto-accept drain snapshots its queue, then waits on the host's key provider. A wallet
/// removed and registered again meanwhile has a queue of its own under the same id: the drain,
/// which can no longer read it, must not dequeue its entries from the store. Neither the entry
/// it was deciding when the wallet was replaced (a key that does not verify the proof clears
/// it) nor the ones after it (a provider that fails leaves the first queued).
#[tokio::test]
async fn should_not_dequeue_a_replaced_wallets_auto_accepts_through_a_stale_drain() {
    for answer_with_a_key in [false, true] {
        stale_auto_accept_drain_dequeues_nothing(answer_with_a_key).await;
    }
}

async fn stale_auto_accept_drain_dequeues_nothing(answer_with_a_key: bool) {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
    use crate::wallet::identity::network::ContactCryptoProvider;
    use tokio::sync::Notify;

    struct WaitingProvider {
        asked: Arc<Notify>,
        answer: Arc<Notify>,
        key: Option<key_wallet::bip32::ExtendedPubKey>,
    }
    #[async_trait::async_trait]
    impl ContactCryptoProvider for WaitingProvider {
        async fn receiving_xpub(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
        ) -> WalletResult<key_wallet::bip32::ExtendedPubKey> {
            self.asked.notify_one();
            self.answer.notified().await;
            self.key.ok_or(PlatformWalletError::WalletLocked)
        }
        async fn ecdh_shared_secret(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
            _peer: &secp256k1::PublicKey,
        ) -> WalletResult<zeroize::Zeroizing<[u8; 32]>> {
            unreachable!()
        }
        async fn export_auto_accept_private_key(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
        ) -> WalletResult<EcdsaSecretKey> {
            unreachable!()
        }
        async fn account_reference(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
            _compact_xpub: &[u8],
            _account_index: u32,
            _version: u32,
        ) -> WalletResult<u32> {
            unreachable!()
        }
        async fn unmask_account_reference(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
            _compact_xpub: &[u8],
            _account_reference: u32,
        ) -> WalletResult<(u32, u32)> {
            unreachable!()
        }
        async fn contact_info_seal(
            &self,
            _root_path: &key_wallet::bip32::DerivationPath,
            _derivation_index: u32,
            _contact_id: &[u8; 32],
            _private_data_plaintext: &[u8],
            _private_data_iv: &[u8; 16],
        ) -> WalletResult<crate::wallet::identity::network::ContactInfoSealed> {
            unreachable!()
        }
        async fn contact_info_open(
            &self,
            _root_path: &key_wallet::bip32::DerivationPath,
            _derivation_index: u32,
            _enc_to_user_id: &[u8; 32],
            _private_data_blob: &[u8],
        ) -> WalletResult<crate::wallet::identity::network::ContactInfoOpened> {
            unreachable!()
        }
    }

    #[derive(Debug)]
    struct NeverSigns;
    #[async_trait::async_trait]
    impl dpp::identity::signer::Signer<IdentityPublicKey> for NeverSigns {
        async fn sign(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<BinaryData, dpp::ProtocolError> {
            unreachable!()
        }
        async fn sign_create_witness(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
            unreachable!()
        }
        fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
            unreachable!()
        }
    }

    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    let absent = identifier(0xCC);
    let auto_accept = |contact_id| PendingContactCrypto {
        owner_identity_id: owner,
        contact_id,
        op: PendingContactCryptoOp::AutoAccept,
        enqueued_at_ms: 0,
    };
    let old = manager.registered_wallet(&wallet_id).await;
    {
        let writer = fixtures::writer(wallet_id, &persister);
        let mut state = old.state_mut().await;
        state.add_owner(owner, wallet_id, &writer);
        let mut request = fixtures::request(contact, owner, 50, 0);
        let mut proof = vec![0u8; 70];
        let expiry = u32::try_from(crate::util::now_secs() + 3_600).unwrap();
        proof[1..5].copy_from_slice(&expiry.to_be_bytes());
        request.auto_accept_proof = Some(proof);
        let managed = state.managed_mut(&owner);
        managed
            .add_incoming_contact_request(request, &writer)
            .unwrap();
        let queue = managed.dashpay_pending_contact_crypto_mut();
        queue.push(auto_accept(contact));
        queue.push(auto_accept(absent));
    }

    let provider = WaitingProvider {
        asked: Arc::new(Notify::new()),
        answer: Arc::new(Notify::new()),
        key: answer_with_a_key.then(|| test_receiving_xpub(&owner, &contact)),
    };
    let (asked, answer) = (Arc::clone(&provider.asked), Arc::clone(&provider.answer));
    let drain = tokio::spawn({
        let old = Arc::clone(&old);
        async move {
            old.test_dashpay()
                .drain_auto_accepts_until(&NeverSigns, &provider, None)
                .await
        }
    });
    asked.notified().await;

    manager.remove_wallet(&wallet_id).await.unwrap();
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let current = manager.seeded_wallet(Network::Testnet, &seed).await;
    assert_eq!(current.wallet_id(), wallet_id);
    {
        let writer = fixtures::writer(wallet_id, &persister);
        let mut state = current.state_mut().await;
        state.add_owner(owner, wallet_id, &writer);
        state
            .managed_mut(&owner)
            .dashpay_pending_contact_crypto_mut()
            .push(auto_accept(absent));
    }
    let dequeues = || {
        persister
            .stores
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, changeset)| !changeset.pending_contact_crypto_cleared.is_empty())
            .count()
    };
    let before = dequeues();

    answer.notify_one();
    assert_eq!(drain.await.unwrap(), 0);

    assert_eq!(
        dequeues(),
        before,
        "answered with a key: {answer_with_a_key}"
    );
    assert_eq!(
        current
            .state()
            .await
            .managed(&owner)
            .dashpay()
            .pending_contact_crypto
            .len(),
        1
    );
}

#[tokio::test]
async fn ignore_propagates_persist_failure() {
    let sdk = fixtures::mock_sdk();
    let persister = Arc::new(SharedRecordingPersister::new());
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        handler,
    ));
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    let seed = mnemonic.to_seed("");
    let wallet = manager.seeded_wallet(Network::Testnet, &seed).await;
    let wallet_id = wallet.wallet_id();

    let owner = identifier(0xAA);
    let contact = identifier(0xBB);

    {
        let iw = wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        let p = fixtures::writer(wallet_id, &persister);
        info.add_owner(identifier(0xAA), wallet_id, &p);
        let incoming =
            crate::wallet::identity::types::dashpay::contact_request::ContactRequest::new(
                contact,
                owner,
                1,
                2,
                0,
                vec![7u8; 96],
                100,
                0,
            );
        info.managed_mut(&owner)
            .add_incoming_contact_request(incoming, &p)
            .unwrap();
    }

    persister.refuse_stores(Some(PersistenceErrorKind::Fatal));
    let iw = wallet.identity();
    let result = iw.dashpay().ignore_contact_sender(&owner, &contact).await;
    assert_matches!(result, Err(PlatformWalletError::Persistence(_)));
}

#[tokio::test]
async fn rescan_lowers_synced_height_to_outgoing_request_height_then_is_idempotent() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let p = fixtures::writer(wallet_id, &persister);

    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    forget_recorded_coverage(&manager, wallet_id, owner, contact).await;

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(identifier(0xAA), wallet_id, &p);
        let outgoing = fixtures::request(owner, contact, 100, 0);
        let incoming = fixtures::request(contact, owner, 50, 0);
        info.managed_mut(&owner)
            .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        info.managed_mut(&owner).mark_sent_sweep_completed();
        info.core_wallet.update_synced_height(1000);
    }

    assert_eq!(
        iw.dashpay().reconcile_dashpay_rescan().await.unwrap(),
        Some(100)
    );
    {
        let wm = iw.core.wallet_manager.read().await;
        assert_eq!(wm.info(&wallet_id).core_wallet.synced_height(), 100);
    }

    assert_eq!(iw.dashpay().reconcile_dashpay_rescan().await.unwrap(), None);
    {
        let wm = iw.core.wallet_manager.read().await;
        assert_eq!(wm.info(&wallet_id).core_wallet.synced_height(), 100);
    }
}

async fn seed_owner_requests(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    persister: &Arc<RecordingPersister>,
    wallet_id: WalletId,
    owner: Identifier,
    requests: Vec<ContactRequest>,
) {
    let wallet = manager.registered_wallet(&wallet_id).await;
    let mut wm = wallet.identity().core.wallet_manager.write().await;
    let info = wm.info_mut(&wallet_id);
    if info.identity_manager.managed_identity(&owner).is_none() {
        let p = WalletPersister::new(wallet_id, Arc::clone(persister) as _);
        info.add_owner(owner, wallet_id, &p);
    }
    let managed = info.managed_mut(&owner);
    for request in requests {
        if request.sender_id == owner {
            managed.apply_sent_contact_request(request);
        } else {
            managed.apply_incoming_contact_request(request);
        }
    }
}

#[tokio::test]
async fn should_cover_restored_sent_only_account_in_rescan() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    seed_owner_requests(
        &manager,
        &persister,
        wallet_id,
        owner,
        vec![ContactRequest::new(
            owner,
            contact,
            0,
            0,
            0,
            vec![0; 96],
            100,
            0,
        )],
    )
    .await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        let managed = info.managed_mut(&owner);
        managed.dashpay_rescan_triggered_mut().clear();
        managed.mark_sent_sweep_completed();
        info.core_wallet.update_synced_height(1_000);
    }
    assert_eq!(
        iw.dashpay().reconcile_dashpay_rescan().await.unwrap(),
        Some(100)
    );
    set_synced_height(&manager, wallet_id, 1_000).await;
    assert_eq!(iw.dashpay().reconcile_dashpay_rescan().await.unwrap(), None);

    {
        let p = fixtures::writer(wallet_id, &persister);
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&wallet_id)
            .managed_mut(&owner)
            .add_incoming_contact_request(fixtures::request(contact, owner, 50, 0), &p)
            .unwrap();
    }
    assert_eq!(iw.dashpay().reconcile_dashpay_rescan().await.unwrap(), None);
    assert_eq!(synced_height(&manager, wallet_id).await, 1_000);
}

#[tokio::test]
async fn should_not_rewind_again_after_fresh_send_is_reconciled() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    seed_owner_requests(
        &manager,
        &persister,
        wallet_id,
        owner,
        vec![ContactRequest::new(
            owner,
            contact,
            0,
            0,
            0,
            vec![0; 96],
            100,
            0,
        )],
    )
    .await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    iw.dashpay().reconcile_dashpay_rescan().await.unwrap();
    assert_eq!(synced_height(&manager, wallet_id).await, 100);

    set_synced_height(&manager, wallet_id, 500).await;
    assert_eq!(iw.dashpay().reconcile_dashpay_rescan().await.unwrap(), None);
    assert_eq!(synced_height(&manager, wallet_id).await, 500);
}

#[tokio::test]
async fn should_defer_rescan_until_sent_sweep_completes_then_rewind_to_earliest_height() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    let older = ContactRequest::new(owner, contact, 0, 0, 100, vec![0; 96], 100, 1);
    let newer = ContactRequest::new(owner, contact, 0, 0, 101, vec![0; 96], 500, 2);
    establish_receival_contact_unswept(&manager, &persister, wallet_id, owner, contact, 500, 500)
        .await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let guarded = || async {
        let wm = iw.core.wallet_manager.read().await;
        wm.info(&wallet_id)
            .managed(&owner)
            .dashpay()
            .rescan_triggered
            .contains(&contact)
    };

    assert_eq!(iw.dashpay().reconcile_dashpay_rescan().await.unwrap(), None);
    assert_eq!(synced_height(&manager, wallet_id).await, 1_000);
    assert!(!guarded().await);

    {
        let p = fixtures::writer(wallet_id, &persister);
        let mut wm = iw.core.wallet_manager.write().await;
        let managed = wm.info_mut(&wallet_id).managed_mut(&owner);
        assert!(ingest_sent_sweep(
            managed,
            &p,
            owner,
            vec![older, newer],
            true
        ));
    }

    assert_eq!(
        iw.dashpay().reconcile_dashpay_rescan().await.unwrap(),
        Some(100)
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 100);
    assert!(guarded().await);
}

#[tokio::test]
async fn should_not_rewind_again_when_established_contact_is_replayed_after_reconcile() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    let outgoing = fixtures::request(owner, contact, 100, 0);
    let incoming = fixtures::request(contact, owner, 100, 0);
    seed_owner_requests(
        &manager,
        &persister,
        wallet_id,
        owner,
        vec![outgoing.clone(), incoming.clone()],
    )
    .await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    wallet
        .test_dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    rescan(&wallet).await;
    assert_eq!(synced_height(&manager, wallet_id).await, 100);

    let mut contacts = crate::changeset::ContactChangeSet::default();
    contacts.established.insert(
        crate::changeset::SentContactRequestKey {
            owner_id: owner,
            recipient_id: contact,
        },
        EstablishedContact::new(contact, outgoing, incoming),
    );
    wallet
        .apply(PlatformWalletChangeSet {
            contacts: Some(contacts),
            ..Default::default()
        })
        .await
        .unwrap();

    set_synced_height(&manager, wallet_id, 500).await;
    assert_eq!(rescan(&wallet).await, None);
    assert_eq!(synced_height(&manager, wallet_id).await, 500);
}

#[tokio::test]
async fn should_ignore_contact_request_in_receiving_checkpoint() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    let rotated = 1 << ACCOUNT_REFERENCE_VERSION_SHIFT;
    seed_owner_requests(
        &manager,
        &persister,
        wallet_id,
        owner,
        vec![
            ContactRequest::new(owner, contact, 0, 0, 0, vec![0; 96], 200, 0),
            ContactRequest::new(contact, owner, 0, 0, rotated, vec![0; 96], 10, 0),
        ],
    )
    .await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    iw.dashpay().reconcile_dashpay_rescan().await.unwrap();
    assert_eq!(synced_height(&manager, wallet_id).await, 200);

    set_synced_height(&manager, wallet_id, 1_000).await;
    {
        let p = fixtures::writer(wallet_id, &persister);
        let mut wm = iw.core.wallet_manager.write().await;
        let managed = wm.info_mut(&wallet_id).managed_mut(&owner);
        let incoming = managed
            .dashpay()
            .incoming_contact_requests()
            .get(&contact)
            .cloned()
            .unwrap();
        let sent = managed
            .dashpay()
            .sent_contact_requests()
            .get(&contact)
            .cloned()
            .unwrap();
        managed.apply_established_contact(EstablishedContact::new(contact, sent, incoming));
        managed.dashpay_rescan_triggered_mut().insert(contact);
        let rekeyed = managed
            .apply_rotated_incoming_request(
                ContactRequest::new(contact, owner, 0, 0, rotated + 1, vec![0; 96], 5, 0),
                &p,
            )
            .unwrap();
        assert!(rekeyed);
    }
    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    assert_eq!(
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile after contact rotation"),
        None
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 1_000);
}

async fn establish_receival_contact(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    persister: &Arc<RecordingPersister>,
    wallet_id: WalletId,
    owner: Identifier,
    contact: Identifier,
    out_height: u32,
    in_height: u32,
) {
    establish_receival_contact_unswept(
        manager, persister, wallet_id, owner, contact, out_height, in_height,
    )
    .await;
    mark_sent_sweep_completed(manager, wallet_id, owner).await;
}

async fn mark_sent_sweep_completed(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
    owner: Identifier,
) {
    let wallet = manager.registered_wallet(&wallet_id).await;
    let mut wm = wallet.identity().core.wallet_manager.write().await;
    wm.info_mut(&wallet_id)
        .managed_mut(&owner)
        .mark_sent_sweep_completed();
}

async fn establish_receival_contact_unswept(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    persister: &Arc<RecordingPersister>,
    wallet_id: WalletId,
    owner: Identifier,
    contact: Identifier,
    out_height: u32,
    in_height: u32,
) {
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(persister) as _);
    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    let mut wm = iw.core.wallet_manager.write().await;
    let info = wm.info_mut(&wallet_id);
    if info.identity_manager.managed_identity(&owner).is_none() {
        info.add_owner(owner, wallet_id, &p);
    }
    let outgoing = fixtures::request(owner, contact, out_height, 0);
    let incoming = fixtures::request(contact, owner, in_height, 0);
    info.managed_mut(&owner)
        .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
    // Registration records its own coverage now. These fixtures exercise
    // the reconcile's rewind path, which serves accounts persisted before
    // the record existed (and hosts that do not store it), so model that:
    // the account is on file, the record does not know it.
    info.dashpay_backfill
        .retain(|o, c, _| (o, c) != (&owner, &contact));
}

async fn forget_recorded_coverage(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
    owner: Identifier,
    contact: Identifier,
) {
    let mut wm = manager.wallet_manager.write().await;
    wm.info_mut(&wallet_id)
        .dashpay_backfill
        .retain(|o, c, _| (o, c) != (&owner, &contact));
}

async fn set_synced_height(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
    height: u32,
) {
    let mut durable = manager.durable_cursors.lock().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let mut wm = wallet.identity().core.wallet_manager.write().await;
    wm.info_mut(&wallet_id)
        .core_wallet
        .update_synced_height(height);
    durable.insert(wallet_id, DurableCursor::at(height));
}

async fn rewind_epoch(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
) -> u64 {
    manager
        .wallet_manager
        .read()
        .await
        .info(&wallet_id)
        .rewind_barrier
        .epoch()
}

async fn synced_height(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
) -> u32 {
    let wallet = manager.registered_wallet(&wallet_id).await;
    let wm = wallet.identity().core.wallet_manager.read().await;
    wm.info(&wallet_id).core_wallet.synced_height()
}

#[tokio::test]
async fn rescan_does_not_redundantly_rewind_a_forward_covered_contact() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;

    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 500, 500).await;
    set_synced_height(&manager, wallet_id, 450).await;

    let iw_wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&iw_wallet).await, None);
    assert_eq!(synced_height(&manager, wallet_id).await, 450);

    // Forward sync climbs past the request checkpoint. The contact was marked,
    // so the next sweep must not re-lower to 500.
    set_synced_height(&manager, wallet_id, 600).await;
    assert_eq!(rescan(&iw_wallet).await, None);
    assert_eq!(synced_height(&manager, wallet_id).await, 600);
}

#[tokio::test]
async fn should_rewind_to_min_checkpoint_across_contacts_and_settle_drip_feed() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let c_a = identifier(0xA1);
    let c_b = identifier(0xB2);
    let c_c = identifier(0xC3);

    establish_receival_contact(&manager, &persister, wallet_id, owner, c_a, 300, 300).await;
    establish_receival_contact(&manager, &persister, wallet_id, owner, c_b, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1000).await;

    let iw_wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&iw_wallet).await, Some(100));
    assert_eq!(synced_height(&manager, wallet_id).await, 100);

    assert_eq!(rescan(&iw_wallet).await, None);

    establish_receival_contact(&manager, &persister, wallet_id, owner, c_c, 50, 50).await;
    assert_eq!(synced_height(&manager, wallet_id).await, 100);
    assert_eq!(rescan(&iw_wallet).await, Some(50));
    assert_eq!(rescan(&iw_wallet).await, None);
}

#[tokio::test]
async fn should_rewind_to_min_checkpoint_across_owner_identities_sharing_a_wallet() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner_a = identifier(0xAA);
    let owner_b = identifier(0xAB);
    let contact_a = identifier(0xA1);
    let contact_b = identifier(0xB1);

    {
        let wallet = manager.registered_wallet(&wallet_id).await;
        let mut wm = wallet.identity().core.wallet_manager.write().await;
        let p = fixtures::writer(wallet_id, &persister);
        let info = wm.info_mut(&wallet_id);
        for (index, owner) in [(0, owner_a), (1, owner_b)] {
            info.identity_manager
                .add_identity(bare_identity(owner.to_buffer()), index, wallet_id, &p)
                .unwrap();
        }
    }
    establish_receival_contact(
        &manager, &persister, wallet_id, owner_a, contact_a, 300, 300,
    )
    .await;
    establish_receival_contact(
        &manager, &persister, wallet_id, owner_b, contact_b, 2_000, 2_000,
    )
    .await;
    set_synced_height(&manager, wallet_id, 1_000).await;

    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    assert_eq!(
        iw.dashpay().reconcile_dashpay_rescan().await.unwrap(),
        Some(300)
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 300);
    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        let guarded = |owner: &Identifier, contact: &Identifier| {
            info.managed(owner)
                .dashpay()
                .rescan_triggered
                .contains(contact)
        };
        assert!(guarded(&owner_a, &contact_a));
        assert!(guarded(&owner_b, &contact_b));
        assert!(!guarded(&owner_a, &contact_b) && !guarded(&owner_b, &contact_a));
    }

    set_synced_height(&manager, wallet_id, 2_500).await;
    assert_eq!(iw.dashpay().reconcile_dashpay_rescan().await.unwrap(), None);
    assert_eq!(synced_height(&manager, wallet_id).await, 2_500);
}

#[tokio::test]
async fn rescan_is_a_noop_when_synced_height_is_zero() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;

    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 0).await;

    let iw_wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&iw_wallet).await, None);
    assert_eq!(synced_height(&manager, wallet_id).await, 0);
    let wm = manager.wallet_manager.read().await;
    assert!(wm
        .info(&wallet_id)
        .dashpay_backfill
        .covers(&owner, &contact, 0, 100));
}

/// The persisted half of the rescan guard, captured from a live manager the way a host stores it:
/// the wallet, its managed info (accounts and cursor), its identities with the in-memory marks
/// cleared, and the backfill record from the last round the manager stored.
struct ReloadPersister {
    wallet: key_wallet::Wallet,
    managed: key_wallet::wallet::ManagedWalletInfo,
    identities: BTreeMap<
        crate::wallet::identity::RegistrationIndex,
        crate::wallet::identity::ManagedIdentity,
    >,
    backfill: crate::changeset::DashPayBackfillRecord,
    stores: Mutex<Vec<(WalletId, PlatformWalletChangeSet)>>,
}

impl PlatformWalletPersistence for ReloadPersister {
    fn stores_dashpay_backfill(&self) -> bool {
        true
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        PersistenceCapabilities::ATOMIC_CHANGESETS
            .union(PersistenceCapabilities::ACCOUNT_ADDRESS_POOLS)
    }

    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.stores.lock().unwrap().push((wallet_id, changeset));
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let wallet_id = self.wallet.compute_wallet_id();
        let mut wallet_identities = BTreeMap::new();
        wallet_identities.insert(wallet_id, self.identities.clone());
        let mut wallets = BTreeMap::new();
        wallets.insert(
            wallet_id,
            crate::changeset::ClientWalletStartState {
                wallet: self.wallet.clone(),
                wallet_info: self.managed.clone(),
                identity_manager: crate::changeset::IdentityManagerStartState {
                    wallet_identities,
                    ..Default::default()
                },
                unused_asset_locks: BTreeMap::new(),
                unconfirmed_outgoing_txs: Vec::new(),
                dashpay_backfill: self.backfill.clone(),
                funding_issuance_floors: Default::default(),
            },
        );
        Ok(ClientStartState {
            wallets,
            ..Default::default()
        })
    }
}

async fn reload_snapshot(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
    owner: Identifier,
    persisted_synced_height: u32,
    backfill: Option<crate::changeset::DashPayBackfillRecord>,
) -> ReloadPersister {
    let wm = manager.wallet_manager.read().await;
    let wallet = wm.get_wallet(&wallet_id).unwrap().clone();
    let info = wm.info(&wallet_id);
    let mut managed = info.core_wallet.clone();
    managed.metadata.synced_height = persisted_synced_height;
    let mut identity = info.managed(&owner).clone();
    identity.dashpay_rescan_triggered_mut().clear();
    let mut identities = BTreeMap::new();
    identities.insert(0, identity);
    ReloadPersister {
        wallet,
        managed,
        identities,
        backfill: backfill.unwrap_or_else(|| info.dashpay_backfill.clone()),
        stores: Mutex::default(),
    }
}

async fn reload(
    persister: ReloadPersister,
) -> (
    Arc<PlatformWalletManager<ReloadPersister>>,
    Arc<ReloadPersister>,
    WalletId,
) {
    let wallet_id = persister.wallet.compute_wallet_id();
    let persister = Arc::new(persister);
    let sdk = fixtures::mock_sdk();
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        handler,
    ));
    manager.load_from_persistor().await.unwrap();
    (manager, persister, wallet_id)
}

fn last_stored_record(
    stores: &[(WalletId, PlatformWalletChangeSet)],
) -> Option<&PlatformWalletChangeSet> {
    stores
        .iter()
        .rev()
        .map(|(_, cs)| cs)
        .find(|cs| cs.dashpay_backfill.is_some())
}

#[tokio::test]
async fn should_cover_unswept_contact_from_initial_scan_floor() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    establish_receival_contact_unswept(&manager, &persister, wallet_id, owner, contact, 500, 500)
        .await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&wallet).await, None);
    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        assert_eq!(
            info.dashpay_backfill.covered_from(&owner, &contact, 0),
            Some(0)
        );
    }
    set_synced_height(&manager, wallet_id, 1_000).await;
    {
        let mut wm = manager.wallet_manager.write().await;
        let managed = wm.info_mut(&wallet_id).managed_mut(&owner);
        managed.note_sent_request_core_height(contact, 100);
        managed.mark_sent_sweep_completed();
    }
    assert_eq!(rescan(&wallet).await, None);
    assert_eq!(synced_height(&manager, wallet_id).await, 1_000);
}

#[tokio::test]
async fn should_resume_sent_only_backfill_after_restart() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    seed_owner_requests(
        &manager,
        &persister,
        wallet_id,
        owner,
        vec![ContactRequest::new(
            owner,
            contact,
            0,
            0,
            0,
            vec![0; 96],
            100,
            0,
        )],
    )
    .await;
    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    wallet
        .test_dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    set_synced_height(&manager, wallet_id, 1_000).await;
    assert_eq!(rescan(&wallet).await, Some(100));
    {
        let stores = persister.stores.lock().unwrap();
        let round = last_stored_record(&stores).unwrap();
        assert_eq!(
            round.core.as_ref().and_then(|core| core.synced_height),
            Some(100)
        );
        assert_eq!(
            round
                .dashpay_backfill
                .as_ref()
                .unwrap()
                .covered_from(&owner, &contact, 0),
            Some(100)
        );
    }
    let snapshot = reload_snapshot(&manager, wallet_id, owner, 400, None).await;
    let (restarted, _, _) = reload(snapshot).await;
    let restored = restarted.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&restored).await, None);
    assert_eq!(synced_height_of(&restarted, wallet_id).await, 400);
}

#[tokio::test]
async fn rescan_resumes_from_the_persisted_cursor_after_a_reload_instead_of_rewinding_again() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    persister.stores.lock().unwrap().clear();

    let wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&wallet).await, Some(100));

    {
        let stores = persister.stores.lock().unwrap();
        let round = last_stored_record(&stores).unwrap();
        assert_eq!(
            round.core.as_ref().and_then(|core| core.synced_height),
            Some(100)
        );
        let record = round.dashpay_backfill.as_ref().unwrap();
        assert_eq!((record.floor, record.rewound_from), (100, 1_000));
        assert_eq!(record.covered_from(&owner, &contact, 0), Some(100));
        assert!(record.is_pending(100));
        assert!(!record.is_complete(999));
        assert!(record.is_complete(1_000));
    }

    let snapshot = reload_snapshot(&manager, wallet_id, owner, 400, None).await;
    let (restarted, restarted_persister, _) = reload(snapshot).await;
    let restored = restarted.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&restored).await, None);
    {
        let wm = restarted.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        assert_eq!(info.core_wallet.synced_height(), 400);
        assert!(info
            .managed(&owner)
            .dashpay()
            .rescan_triggered
            .contains(&contact));
        assert!(info.dashpay_backfill.is_pending(400));
    }
    assert!(restarted_persister
        .stores
        .lock()
        .unwrap()
        .iter()
        .all(|(_, cs)| cs.dashpay_backfill.is_none()));

    {
        let mut wm = restarted.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.core_wallet.update_synced_height(1_000);
    }
    assert_eq!(rescan(&restored).await, None);
    {
        let wm = restarted.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        assert!(info.dashpay_backfill.is_complete(1_000));
        assert_eq!(info.core_wallet.synced_height(), 1_000);
    }

    let without = reload_snapshot(
        &manager,
        wallet_id,
        owner,
        400,
        Some(crate::changeset::DashPayBackfillRecord::default()),
    )
    .await;
    let (bare, _, _) = reload(without).await;
    assert_eq!(
        bare.registered_wallet(&wallet_id)
            .await
            .test_dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        Some(100)
    );
}

#[tokio::test]
async fn rescan_reload_rewinds_for_a_contact_whose_checkpoint_dropped_below_its_covered_height() {
    use crate::wallet::identity::EstablishedContact;

    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&wallet).await, Some(100));

    let mut snapshot = reload_snapshot(&manager, wallet_id, owner, 400, None).await;
    let outgoing = fixtures::request(owner, contact, 50, 0);
    let incoming = fixtures::request(contact, owner, 100, 0);
    snapshot
        .identities
        .get_mut(&0)
        .unwrap()
        .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
    assert_eq!(
        snapshot.backfill.covered_from(&owner, &contact, 0),
        Some(100)
    );

    let (restarted, restarted_persister, _) = reload(snapshot).await;
    assert_eq!(
        restarted
            .registered_wallet(&wallet_id)
            .await
            .test_dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        Some(50)
    );
    let wm = restarted.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    assert_eq!(info.core_wallet.synced_height(), 50);
    assert_eq!(
        info.dashpay_backfill.covered_from(&owner, &contact, 0),
        Some(50)
    );
    assert_eq!(
        (
            info.dashpay_backfill.floor,
            info.dashpay_backfill.rewound_from
        ),
        (50, 1_000)
    );
    let stores = restarted_persister.stores.lock().unwrap();
    let round = last_stored_record(&stores).unwrap();
    assert_eq!(
        round.core.as_ref().and_then(|core| core.synced_height),
        Some(50)
    );
}

#[tokio::test]
async fn rescan_reload_rearms_a_receival_contact_the_record_never_listed() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let covered = identifier(0xBB);
    let newcomer = identifier(0xCC);
    establish_receival_contact(&manager, &persister, wallet_id, owner, covered, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&wallet).await, Some(100));
    let record = {
        let wm = manager.wallet_manager.read().await;
        wm.info(&wallet_id).dashpay_backfill.clone()
    };
    assert_eq!(record.covered().len(), 1);

    establish_receival_contact(&manager, &persister, wallet_id, owner, newcomer, 300, 300).await;
    let snapshot = reload_snapshot(&manager, wallet_id, owner, 400, Some(record)).await;
    let (restarted, _, _) = reload(snapshot).await;
    assert_eq!(
        restarted
            .registered_wallet(&wallet_id)
            .await
            .test_dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        Some(300)
    );
    let wm = restarted.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    assert_eq!(info.core_wallet.synced_height(), 300);
    assert_eq!(
        info.dashpay_backfill.covered_from(&owner, &covered, 0),
        Some(100)
    );
    assert_eq!(
        info.dashpay_backfill.covered_from(&owner, &newcomer, 0),
        Some(300)
    );
    assert_eq!(
        (
            info.dashpay_backfill.floor,
            info.dashpay_backfill.rewound_from
        ),
        (100, 1_000)
    );
}

#[tokio::test]
async fn a_second_receival_account_for_a_covered_pair_is_rewound_not_inherited() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let dashpay = wallet.test_dashpay();
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), Some(100));
    assert_eq!(rewind_epoch(&manager, wallet_id).await, 1);
    set_synced_height(&manager, wallet_id, 1_000).await;
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), None);

    dashpay
        .register_contact_account(
            &owner,
            &contact,
            1,
            test_receiving_xpub(&owner, &identifier(0xDD)),
        )
        .await
        .unwrap();
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), Some(100));
    let wm = manager.wallet_manager.read().await;
    let record = &wm.info(&wallet_id).dashpay_backfill;
    assert_eq!(record.covered_from(&owner, &contact, 0), Some(100));
    assert_eq!(record.covered_from(&owner, &contact, 1), Some(100));
    let stores = persister.stores.lock().unwrap();
    assert_eq!(
        last_stored_record(&stores)
            .and_then(|cs| cs.dashpay_backfill.as_ref())
            .unwrap()
            .covered()
            .len(),
        2
    );
}

fn encrypted_contact_xpub(
    owner: &Identifier,
    contact: &Identifier,
    shared_key: &[u8; 32],
) -> Vec<u8> {
    let compact = contact_keys(owner, contact).compact.to_bytes();
    platform_encryption::encrypt_extended_public_key(shared_key, &[0x11u8; 16], &compact)
}

#[tokio::test]
async fn external_account_registration_leaves_the_scan_cursor_untouched() {
    use crate::wallet::identity::{ContactRequest, EstablishedContact};

    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let p = fixtures::writer(wallet_id, &persister);
    let shared_key = [0x55u8; 32];
    let encrypted = encrypted_contact_xpub(&owner, &contact, &shared_key);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(owner, wallet_id, &p);
        let outgoing = fixtures::request(owner, contact, 1_226_329, 0);
        let incoming =
            ContactRequest::new(contact, owner, 0, 0, 0, encrypted.clone(), 1_226_329, 0);
        info.managed_mut(&owner)
            .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        info.core_wallet.update_synced_height(1_560_740);
    }
    let registration = iw
        .dashpay()
        .register_external_contact_account(
            &owner,
            &bare_identity(contact.to_buffer()),
            &encrypted,
            zeroize::Zeroizing::new(shared_key),
        )
        .await
        .unwrap();
    assert_eq!(
        registration,
        crate::wallet::identity::network::contacts::ExternalAccountRegistration::Built
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 1_560_740);
}

#[tokio::test]
async fn a_cold_start_with_persisted_accounts_and_record_leaves_the_cursor_at_the_tip() {
    use crate::wallet::identity::{ContactRequest, EstablishedContact};

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let contacts: Vec<Identifier> = (1..=8u8).map(identifier).collect();
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let p = fixtures::writer(wallet_id, &persister);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(owner, wallet_id, &p);
        let managed = info.managed_mut(&owner);
        for (i, contact) in contacts.iter().enumerate() {
            let height = 1_226_329 + (i as u32) * 5_000;
            let outgoing = fixtures::request(owner, *contact, height, 0);
            let ciphertext = encrypted_contact_xpub(&owner, contact, &[0x55u8; 32]);
            let incoming = ContactRequest::new(*contact, owner, 0, 0, 7, ciphertext, height, 0);
            managed
                .apply_established_contact(EstablishedContact::new(*contact, outgoing, incoming));
        }
    }
    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    set_synced_height(&manager, wallet_id, 1_560_740).await;
    let shared_key = [0x55u8; 32];
    for contact in &contacts {
        iw.dashpay()
            .register_contact_account(&owner, contact, 0, test_receiving_xpub(&owner, contact))
            .await
            .unwrap();
        let encrypted = encrypted_contact_xpub(&owner, contact, &shared_key);
        iw.dashpay()
            .register_external_contact_account(
                &owner,
                &bare_identity(contact.to_buffer()),
                &encrypted,
                zeroize::Zeroizing::new(shared_key),
            )
            .await
            .unwrap();
        iw.dashpay()
            .note_external_account_registered(&owner, contact, &encrypted)
            .await;
    }
    assert_eq!(synced_height(&manager, wallet_id).await, 1_560_740);
    assert_eq!(
        iw.dashpay().reconcile_dashpay_rescan().await.unwrap(),
        Some(1_226_329)
    );
    set_synced_height(&manager, wallet_id, 1_560_740).await;

    let snapshot = reload_snapshot(&manager, wallet_id, owner, 1_560_740, None).await;
    let (restarted, _, _) = reload(snapshot).await;
    {
        let wm = restarted.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        let managed = info.managed(&owner);
        for contact in &contacts {
            let established = managed.dashpay().established_contacts()[contact].clone();
            assert_eq!(established.external_account_reference, Some(7));
            assert!(!external_account_needs_rebuild(&established, true));
        }
        assert!(
            crate::wallet::identity::network::dashpay_view::DashPayView::<
                SpvBroadcaster,
            >::collect_account_build_candidates(info, &owner)
            .is_empty(),
            "both accounts persisted: the contact pass has nothing to build"
        );
    }
    let restored = restarted.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&restored).await, None);
    assert_eq!(synced_height_of(&restarted, wallet_id).await, 1_560_740);

    // A host that did not carry the marker: the pass tears the outbound
    // accounts down and the drain rebuilds them — and even that must not
    // move the cursor any more.
    let mut bare = reload_snapshot(&manager, wallet_id, owner, 1_560_740, None).await;
    for contact in &contacts {
        let established = bare.identities[&0].dashpay().established_contacts()[contact].clone();
        let mut stripped = established.clone();
        stripped.external_account_reference = None;
        bare.identities
            .get_mut(&0)
            .unwrap()
            .apply_established_contact(stripped);
        assert!(external_account_needs_rebuild(
            &bare.identities[&0].dashpay().established_contacts()[contact],
            true
        ));
    }
    let (restarted, _, _) = reload(bare).await;
    let restored = restarted.registered_wallet(&wallet_id).await;
    for contact in &contacts {
        {
            let mut wm = restarted.wallet_manager.write().await;
            let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
            let key = account_key(owner, *contact);
            wallet.accounts.dashpay_external_accounts.remove(&key);
            info.core_wallet
                .accounts
                .dashpay_external_accounts
                .remove(&key);
        }
        let encrypted = encrypted_contact_xpub(&owner, contact, &shared_key);
        assert_eq!(
            restored
                .test_dashpay()
                .register_external_contact_account(
                    &owner,
                    &bare_identity(contact.to_buffer()),
                    &encrypted,
                    zeroize::Zeroizing::new(shared_key),
                )
                .await
                .unwrap(),
            crate::wallet::identity::network::contacts::ExternalAccountRegistration::Built
        );
    }
    assert_eq!(rescan(&restored).await, None);
    assert_eq!(synced_height_of(&restarted, wallet_id).await, 1_560_740);
}

#[tokio::test]
async fn late_discovered_contacts_rewind_once_and_a_mid_climb_kill_resumes_from_the_cursor() {
    use crate::wallet::identity::{ContactRequest, EstablishedContact};

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let contacts: Vec<Identifier> = (1..=8u8).map(identifier).collect();
    let shared_key = [0x55u8; 32];
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let p = fixtures::writer(wallet_id, &persister);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(owner, wallet_id, &p);
        let managed = info.managed_mut(&owner);
        for (i, contact) in contacts.iter().enumerate() {
            let height = 1_226_329 + (i as u32) * 5_000;
            let outgoing = fixtures::request(owner, *contact, height, 0);
            let ciphertext = encrypted_contact_xpub(&owner, contact, &shared_key);
            let incoming = ContactRequest::new(*contact, owner, 0, 0, 7, ciphertext, height, 0);
            managed
                .apply_established_contact(EstablishedContact::new(*contact, outgoing, incoming));
        }
    }
    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    set_synced_height(&manager, wallet_id, 1_560_731).await;
    persister.stores.lock().unwrap().clear();

    let mut lowering_rounds = 0usize;
    for contact in &contacts {
        let before = persister.stores.lock().unwrap().len();
        iw.dashpay()
            .register_contact_account(&owner, contact, 0, test_receiving_xpub(&owner, contact))
            .await
            .unwrap();
        let encrypted = encrypted_contact_xpub(&owner, contact, &shared_key);
        iw.dashpay()
            .register_external_contact_account(
                &owner,
                &bare_identity(contact.to_buffer()),
                &encrypted,
                zeroize::Zeroizing::new(shared_key),
            )
            .await
            .unwrap();
        iw.dashpay()
            .note_external_account_registered(&owner, contact, &encrypted)
            .await;
        let stores = persister.stores.lock().unwrap();
        lowering_rounds += stores[before..]
            .iter()
            .filter(|(_, cs)| {
                cs.core
                    .as_ref()
                    .and_then(|core| core.synced_height)
                    .is_some()
            })
            .count();
    }
    assert_eq!(lowering_rounds, 0);
    assert_eq!(synced_height(&manager, wallet_id).await, 1_560_731);
    assert_eq!(
        iw.dashpay().reconcile_dashpay_rescan().await.unwrap(),
        Some(1_226_329)
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 1_226_329);
    {
        let stores = persister.stores.lock().unwrap();
        let lowering = stores
            .iter()
            .find(|(_, cs)| {
                cs.core
                    .as_ref()
                    .and_then(|core| core.synced_height)
                    .is_some()
            })
            .map(|(_, cs)| cs)
            .unwrap();
        assert_eq!(
            lowering.core.as_ref().and_then(|core| core.synced_height),
            Some(1_226_329)
        );
        let record = lowering.dashpay_backfill.as_ref().unwrap();
        assert_eq!((record.floor, record.rewound_from), (1_226_329, 1_560_731));
        let last = last_stored_record(&stores)
            .unwrap()
            .dashpay_backfill
            .as_ref()
            .unwrap();
        assert_eq!((last.floor, last.rewound_from), (1_226_329, 1_560_731));
        for contact in &contacts {
            assert!(last.covered_from(&owner, contact, 0).is_some());
        }
    }

    let snapshot = reload_snapshot(&manager, wallet_id, owner, 1_400_000, None).await;
    let (restarted, restarted_persister, _) = reload(snapshot).await;
    let restored = restarted.registered_wallet(&wallet_id).await;
    {
        let wm = restarted.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        let managed = info.managed(&owner);
        for contact in &contacts {
            assert!(!external_account_needs_rebuild(
                &managed.dashpay().established_contacts()[contact],
                true
            ));
        }
        assert!(
            crate::wallet::identity::network::dashpay_view::DashPayView::<
                SpvBroadcaster,
            >::collect_account_build_candidates(info, &owner)
            .is_empty()
        );
        assert!(info.dashpay_backfill.is_pending(1_400_000));
    }
    for contact in &contacts {
        restored
            .test_dashpay()
            .register_contact_account(&owner, contact, 0, test_receiving_xpub(&owner, contact))
            .await
            .unwrap();
    }
    assert_eq!(rescan(&restored).await, None);
    assert_eq!(synced_height_of(&restarted, wallet_id).await, 1_400_000);
    assert!(restarted_persister
        .stores
        .lock()
        .unwrap()
        .iter()
        .all(|(_, cs)| cs
            .core
            .as_ref()
            .and_then(|core| core.synced_height)
            .is_none()));
    let wm = restarted.wallet_manager.read().await;
    let record = &wm.info(&wallet_id).dashpay_backfill;
    assert_eq!((record.floor, record.rewound_from), (1_226_329, 1_560_731));
    assert!(record.is_pending(1_400_000));
    assert!(record.is_complete(1_560_731));
}

#[tokio::test]
async fn an_account_add_rewind_is_owed_to_the_next_record_round() {
    use key_wallet::account::{AccountType, StandardAccountType};
    use key_wallet::wallet::managed_wallet_info::managed_account_operations::ManagedAccountOperations;

    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.core_wallet.metadata.birth_height = 101;
        ManagedAccountOperations::add_managed_account_from_xpub(
            info,
            AccountType::Standard {
                index: ChildIndex::new_const(9),
                standard_account_type: StandardAccountType::BIP44Account,
            },
            test_receiving_xpub(&owner, &identifier(0xEE)),
        )
        .unwrap();
        assert_eq!(info.core_wallet.metadata.synced_height, 100);
        assert_eq!(info.dashpay_backfill.unpersisted_cursor, Some(100));
        assert_eq!(info.rewind_barrier.epoch(), 1);
    }

    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 200, 200).await;
    persister.stores.lock().unwrap().clear();
    let wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&wallet).await, None);
    let stores = persister.stores.lock().unwrap();
    let round = last_stored_record(&stores).unwrap();
    let core = round.core.as_ref().unwrap();
    assert_eq!(core.synced_height, Some(100));
    assert!(core.synced_height_is_rewind);
}

async fn recreate_on_host(
    backfill: crate::changeset::DashPayBackfillRecord,
) -> (
    Arc<PlatformWalletManager<ReloadPersister>>,
    Arc<ReloadPersister>,
    Arc<PlatformWallet>,
    WalletId,
) {
    recreate_on_host_at(backfill, 1_000, None).await
}

async fn recreate_on_host_at(
    backfill: crate::changeset::DashPayBackfillRecord,
    host_cursor: u32,
    leftover_entry: Option<crate::changeset::DurableCursor>,
) -> (
    Arc<PlatformWalletManager<ReloadPersister>>,
    Arc<ReloadPersister>,
    Arc<PlatformWallet>,
    WalletId,
) {
    let (donor, _donor_persister, wallet_id) = make_wallet().await;
    let (wallet, mut managed) = {
        let wm = donor.wallet_manager.read().await;
        (
            wm.get_wallet(&wallet_id).unwrap().clone(),
            wm.info(&wallet_id).core_wallet.clone(),
        )
    };
    managed.metadata.synced_height = host_cursor;
    let host = Arc::new(ReloadPersister {
        wallet,
        managed,
        identities: BTreeMap::new(),
        backfill,
        stores: Mutex::default(),
    });
    let sdk = fixtures::mock_sdk();
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
    if let Some(entry) = leftover_entry {
        manager
            .durable_cursors
            .lock()
            .await
            .insert(wallet_id, entry);
    }
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let recreated = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(101),
        )
        .await
        .unwrap();
    assert_eq!(recreated.wallet_id(), wallet_id);
    (manager, host, recreated, wallet_id)
}

async fn establish_on_recreated(
    manager: &Arc<PlatformWalletManager<ReloadPersister>>,
    host: &Arc<ReloadPersister>,
    wallet: &Arc<PlatformWallet>,
    owner: Identifier,
    contact: Identifier,
    checkpoint: u32,
) {
    use crate::wallet::identity::EstablishedContact;
    let wallet_id = wallet.wallet_id();
    wallet
        .test_dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    let p = WalletPersister::new(wallet_id, Arc::clone(host) as _);
    let mut wm = manager.wallet_manager.write().await;
    let info = wm.info_mut(&wallet_id);
    info.add_owner(owner, wallet_id, &p);
    let outgoing = fixtures::request(owner, contact, checkpoint, 0);
    let incoming = fixtures::request(contact, owner, checkpoint, 0);
    info.managed_mut(&owner)
        .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
    info.managed_mut(&owner).mark_sent_sweep_completed();
}

#[tokio::test]
async fn recreating_a_persisted_wallet_owes_its_lower_cursor_to_the_host() {
    let (manager, host, recreated, wallet_id) = recreate_on_host(Default::default()).await;
    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        assert_eq!(info.core_wallet.metadata.synced_height, 100);
        assert_eq!(info.dashpay_backfill.unpersisted_cursor, Some(100));
    }
    assert_eq!(
        manager
            .durable_cursors
            .lock()
            .await
            .get(&wallet_id)
            .map(|cursor| cursor.height),
        Some(1_000)
    );

    let owner = identifier(0xAA);
    let contact = identifier(0xBB);
    establish_on_recreated(&manager, &host, &recreated, owner, contact, 200).await;
    host.stores.lock().unwrap().clear();
    assert_eq!(rescan(&recreated).await, None);
    let stores = host.stores.lock().unwrap();
    let round = last_stored_record(&stores).unwrap();
    let core = round.core.as_ref().unwrap();
    assert_eq!(core.synced_height, Some(100));
    assert!(core.synced_height_is_rewind);
    assert_eq!(
        round
            .dashpay_backfill
            .as_ref()
            .unwrap()
            .covered_from(&owner, &contact, 0),
        Some(200)
    );
}

#[tokio::test]
async fn a_recreated_wallet_rearms_coverage_for_receival_accounts_it_does_not_hold() {
    let owner = identifier(0xAA);
    let contact = identifier(0xBB);
    let mut host_record = crate::changeset::DashPayBackfillRecord::default();
    host_record.record_pass(900, Some(200), [(owner, contact, 0, 200)]);
    let (manager, host, recreated, wallet_id) = recreate_on_host(host_record.clone()).await;
    {
        let wm = manager.wallet_manager.read().await;
        let record = &wm.info(&wallet_id).dashpay_backfill;
        assert!(record.is_empty());
        assert!(!record.has_extent());
        assert_eq!(record.unpersisted_cursor, Some(100));
    }
    let invalidated = first_store_is_an_empty_record(&host.stores.lock().unwrap());

    accept_successor_advance(&manager, wallet_id, 1_500).await;
    host.stores.lock().unwrap().clear();
    establish_on_recreated(&manager, &host, &recreated, owner, contact, 200).await;
    assert_eq!(rescan(&recreated).await, Some(200));
    {
        let stores = host.stores.lock().unwrap();
        let round = last_stored_record(&stores).unwrap();
        let core = round.core.as_ref().unwrap();
        assert_eq!(core.synced_height, Some(200));
        assert!(core.synced_height_is_rewind);
    }

    assert_only_the_replaced_record_rearms_after_a_crash(
        &manager,
        wallet_id,
        owner,
        1_500,
        invalidated,
        host_record,
    )
    .await;
}

async fn assert_only_the_replaced_record_rearms_after_a_crash(
    manager: &Arc<PlatformWalletManager<ReloadPersister>>,
    wallet_id: WalletId,
    owner: Identifier,
    persisted_cursor: u32,
    replaced: crate::changeset::DashPayBackfillRecord,
    stale: crate::changeset::DashPayBackfillRecord,
) {
    let (wallet, managed, identity) = {
        let wm = manager.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        let mut managed = info.core_wallet.clone();
        managed.metadata.synced_height = persisted_cursor;
        let mut identity = info.managed(&owner).clone();
        identity.dashpay_rescan_triggered_mut().clear();
        (
            wm.get_wallet(&wallet_id).unwrap().clone(),
            managed,
            identity,
        )
    };
    for (record, expected, why) in [
        (replaced, Some(200), "the stored record re-arms the account"),
        (
            stale,
            None,
            "the replaced coverage would have skipped the unwatched range",
        ),
    ] {
        let mut identities = BTreeMap::new();
        identities.insert(0, identity.clone());
        let (restarted, _, _) = reload(ReloadPersister {
            wallet: wallet.clone(),
            managed: managed.clone(),
            identities,
            backfill: record,
            stores: Mutex::default(),
        })
        .await;
        assert_eq!(
            restarted
                .registered_wallet(&wallet_id)
                .await
                .test_dashpay()
                .reconcile_dashpay_rescan()
                .await
                .unwrap(),
            expected,
            "{why}"
        );
    }
}

async fn accept_successor_advance(
    manager: &Arc<PlatformWalletManager<ReloadPersister>>,
    wallet_id: WalletId,
    height: u32,
) {
    let mut durable = manager.durable_cursors.lock().await;
    let mut wm = manager.wallet_manager.write().await;
    wm.info_mut(&wallet_id)
        .core_wallet
        .update_synced_height(height);
    durable.insert(
        wallet_id,
        crate::changeset::DurableCursor {
            height,
            advance_epoch: Some(0),
        },
    );
}

fn first_store_is_an_empty_record(
    stores: &[(WalletId, PlatformWalletChangeSet)],
) -> crate::changeset::DashPayBackfillRecord {
    let (_, first) = stores.first().expect("the publication stored something");
    assert!(first.core.is_none());
    let record = first
        .dashpay_backfill
        .clone()
        .expect("the host's record is replaced before the wallet is published");
    assert!(record.is_empty());
    assert!(!record.has_extent());
    record
}

#[tokio::test]
async fn a_recreated_wallet_replaces_coverage_a_predecessor_stored_after_the_snapshot() {
    let owner = identifier(0xAA);
    let contact = identifier(0xBB);
    let mut predecessor_record = crate::changeset::DashPayBackfillRecord::default();
    predecessor_record.record_pass(900, Some(200), [(owner, contact, 0, 200)]);

    let (manager, host, recreated, wallet_id) = recreate_on_host_at(
        Default::default(),
        1_000,
        Some(crate::changeset::DurableCursor {
            height: 1_000,
            advance_epoch: Some(2),
        }),
    )
    .await;
    let replaced = first_store_is_an_empty_record(&host.stores.lock().unwrap());

    accept_successor_advance(&manager, wallet_id, 1_500).await;
    establish_on_recreated(&manager, &host, &recreated, owner, contact, 200).await;
    assert_only_the_replaced_record_rearms_after_a_crash(
        &manager,
        wallet_id,
        owner,
        1_500,
        replaced,
        predecessor_record,
    )
    .await;
}

#[tokio::test]
async fn loading_drops_coverage_for_a_receival_account_the_wallet_did_not_restore() {
    let owner = identifier(0xAA);
    let contact = identifier(0xBB);
    let mut host_record = crate::changeset::DashPayBackfillRecord::default();
    host_record.record_pass(1_000, Some(200), [(owner, contact, 0, 200)]);

    let (donor, _, wallet_id) = make_wallet().await;
    let (wallet, mut managed) = {
        let wm = donor.wallet_manager.read().await;
        (
            wm.get_wallet(&wallet_id).unwrap().clone(),
            wm.info(&wallet_id).core_wallet.clone(),
        )
    };
    drop(donor);
    managed.metadata.synced_height = 1_000;
    let host = Arc::new(ReloadPersister {
        wallet,
        managed,
        identities: BTreeMap::new(),
        backfill: host_record,
        stores: Mutex::default(),
    });
    let sdk = fixtures::mock_sdk();
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
    manager.load_from_persistor().await.unwrap();

    first_store_is_an_empty_record(&host.stores.lock().unwrap());
    {
        let wm = manager.wallet_manager.read().await;
        assert!(wm.info(&wallet_id).dashpay_backfill.is_empty());
    }

    accept_successor_advance(&manager, wallet_id, 1_500).await;
    let loaded = manager.registered_wallet(&wallet_id).await;
    establish_on_recreated(&manager, &host, &loaded, owner, contact, 200).await;
    assert_eq!(rescan(&loaded).await, Some(200));
}

#[tokio::test]
async fn loading_a_wallet_replaces_coverage_a_predecessor_stored_after_the_snapshot() {
    let owner = identifier(0xAA);
    let contact = identifier(0xBB);
    let mut predecessor_record = crate::changeset::DashPayBackfillRecord::default();
    predecessor_record.record_pass(900, Some(200), [(owner, contact, 0, 200)]);

    let (donor, _, wallet_id) = make_wallet().await;
    let (wallet, mut managed) = {
        let wm = donor.wallet_manager.read().await;
        (
            wm.get_wallet(&wallet_id).unwrap().clone(),
            wm.info(&wallet_id).core_wallet.clone(),
        )
    };
    drop(donor);
    managed.metadata.synced_height = 1_000;
    let host = Arc::new(ReloadPersister {
        wallet,
        managed,
        identities: BTreeMap::new(),
        backfill: Default::default(),
        stores: Mutex::default(),
    });
    let sdk = fixtures::mock_sdk();
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
    manager.durable_cursors.lock().await.insert(
        wallet_id,
        crate::changeset::DurableCursor {
            height: 100,
            advance_epoch: Some(2),
        },
    );
    manager.load_from_persistor().await.unwrap();
    let replaced = first_store_is_an_empty_record(&host.stores.lock().unwrap());
    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        assert_eq!(info.core_wallet.metadata.synced_height, 1_000);
        assert_eq!(info.dashpay_backfill.unpersisted_cursor, None);
    }

    accept_successor_advance(&manager, wallet_id, 1_500).await;
    let loaded = manager.registered_wallet(&wallet_id).await;
    establish_on_recreated(&manager, &host, &loaded, owner, contact, 200).await;
    assert_only_the_replaced_record_rearms_after_a_crash(
        &manager,
        wallet_id,
        owner,
        1_500,
        replaced,
        predecessor_record,
    )
    .await;
}

/// A host whose first `load` returns a stale snapshot and every later one the current state: what a
/// loader sees when a same-id predecessor changed the host after the loader read its start state.
struct SequencedHost {
    stale: ReloadPersister,
    current: ReloadPersister,
    loads: std::sync::atomic::AtomicUsize,
    reread_gate: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
}

impl PlatformWalletPersistence for SequencedHost {
    fn stores_dashpay_backfill(&self) -> bool {
        self.current.stores_dashpay_backfill()
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.current.persistence_capabilities()
    }

    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.current.store(wallet_id, changeset)
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        if self.loads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            self.stale.load()
        } else {
            let gate = self.reread_gate.lock().unwrap().take();
            if let Some((entered, release)) = gate {
                let _ = entered.send(());
                let _ = release.recv();
            }
            self.current.load()
        }
    }
}

#[tokio::test]
async fn loading_after_a_predecessor_replaced_an_xpub_publishes_the_current_account() {
    let owner = identifier(0xAA);
    let contact = identifier(0xBB);
    let (donor, donor_persister, wallet_id) = make_wallet().await;
    establish_receival_contact(
        &donor,
        &donor_persister,
        wallet_id,
        owner,
        contact,
        200,
        200,
    )
    .await;
    let mut stale_record = crate::changeset::DashPayBackfillRecord::default();
    stale_record.record_pass(1_000, Some(200), [(owner, contact, 0, 200)]);
    let stale = reload_snapshot(&donor, wallet_id, owner, 1_000, Some(stale_record)).await;
    let mut current = reload_snapshot(
        &donor,
        wallet_id,
        owner,
        1_000,
        Some(crate::changeset::DashPayBackfillRecord::default()),
    )
    .await;
    drop(donor);
    let xpub_a = stale
        .wallet
        .accounts
        .dashpay_receival_accounts
        .values()
        .next()
        .unwrap()
        .account_xpub;
    let xpub_b = current
        .wallet
        .accounts
        .standard_bip44_accounts
        .get(&ChildIndex::ZERO)
        .unwrap()
        .account_xpub;
    assert_ne!(xpub_a, xpub_b);
    current
        .wallet
        .accounts
        .dashpay_receival_accounts
        .values_mut()
        .next()
        .unwrap()
        .account_xpub = xpub_b;

    let host = Arc::new(SequencedHost {
        stale,
        current,
        loads: std::sync::atomic::AtomicUsize::new(0),
        reread_gate: Mutex::new(None),
    });
    let sdk = fixtures::mock_sdk();
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
    manager
        .durable_cursors
        .lock()
        .await
        .insert(wallet_id, DurableCursor::at(1_000));
    manager.load_from_persistor().await.unwrap();

    let wm = manager.wallet_manager.read().await;
    let published = wm
        .get_wallet(&wallet_id)
        .unwrap()
        .accounts
        .dashpay_receival_accounts
        .values()
        .next()
        .unwrap()
        .account_xpub;
    assert_eq!(published, xpub_b);
    assert_eq!(
        wm.info(&wallet_id)
            .dashpay_backfill
            .covered_from(&owner, &contact, 0),
        None
    );
    assert_eq!(host.loads.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn the_loader_holds_the_cursor_lock_from_its_re_read_to_publication() {
    use std::future::Future;

    let owner = identifier(0xAA);
    let contact = identifier(0xBB);
    let (donor, donor_persister, wallet_id) = make_wallet().await;
    establish_receival_contact(
        &donor,
        &donor_persister,
        wallet_id,
        owner,
        contact,
        200,
        200,
    )
    .await;
    let stale = reload_snapshot(&donor, wallet_id, owner, 1_000, None).await;
    let current = reload_snapshot(&donor, wallet_id, owner, 1_000, None).await;
    drop(donor);
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let host = Arc::new(SequencedHost {
        stale,
        current,
        loads: std::sync::atomic::AtomicUsize::new(0),
        reread_gate: Mutex::new(Some((entered_tx, release_rx))),
    });
    let sdk = fixtures::mock_sdk();
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
    manager
        .durable_cursors
        .lock()
        .await
        .insert(wallet_id, DurableCursor::at(1_000));

    let loader = tokio::spawn({
        let manager = Arc::clone(&manager);
        async move { manager.load_from_persistor().await }
    });
    tokio::task::spawn_blocking(move || entered_rx.recv_timeout(Duration::from_secs(10)))
        .await
        .unwrap()
        .expect("the loader re-reads the host within the deadline");

    let mut registration = Box::pin(manager.durable_cursors.lock());
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(registration.as_mut().poll(&mut cx).is_pending());
    release_tx.send(()).unwrap();

    let guard = registration.await;
    assert!(manager
        .wallet_manager
        .read()
        .await
        .get_wallet(&wallet_id)
        .is_some());
    drop(guard);
    loader.await.unwrap().unwrap();
    assert_eq!(host.loads.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_non_atomic_backend_keeps_the_backfill_record_in_memory_only() {
    let (manager, persister, wallet_id) = make_wallet().await;
    *persister.non_atomic.lock().unwrap() = true;
    *persister.partial_rounds.lock().unwrap() = true;
    let owner = identifier(0xAA);
    let contact = identifier(0xBB);
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    persister.stores.lock().unwrap().clear();

    let wallet = manager.registered_wallet(&wallet_id).await;
    let dashpay = wallet.test_dashpay();
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), Some(100));
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), None);
    assert!(last_stored_record(&persister.stores.lock().unwrap()).is_none());
    let snapshot =
        reload_snapshot(&manager, wallet_id, owner, 1_000, Some(Default::default())).await;
    let (restarted, _, _) = reload(snapshot).await;
    assert_eq!(
        restarted
            .registered_wallet(&wallet_id)
            .await
            .test_dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        Some(100)
    );
}

/// [`ReloadPersister`] behind an inline backend that does not attest
/// atomic changesets.
struct NonAtomicHost(Arc<ReloadPersister>);

impl PlatformWalletPersistence for NonAtomicHost {
    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.0.store(wallet_id, changeset)
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        self.0.load()
    }
}

#[tokio::test]
async fn loading_on_a_non_atomic_backend_invalidates_the_hosts_record() {
    let (donor, donor_persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let contact = identifier(0xBB);
    establish_receival_contact(
        &donor,
        &donor_persister,
        wallet_id,
        owner,
        contact,
        200,
        200,
    )
    .await;
    let mut record = crate::changeset::DashPayBackfillRecord::default();
    record.record_pass(800, None, [(owner, contact, 0, 200)]);
    let host = Arc::new(reload_snapshot(&donor, wallet_id, owner, 800, Some(record)).await);
    drop(donor);

    let sdk = fixtures::mock_sdk();
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(NonAtomicHost(Arc::clone(&host))),
        handler,
    ));
    manager.load_from_persistor().await.unwrap();
    first_store_is_an_empty_record(&host.stores.lock().unwrap());
    let wm = manager.wallet_manager.read().await;
    assert!(wm.info(&wallet_id).dashpay_backfill.is_empty());
}

#[tokio::test]
async fn a_superseded_outbound_registration_writes_nothing_and_the_marker_stays_bound() {
    use crate::wallet::identity::{ContactRequest, EstablishedContact};

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let contact = identifier(0x01);
    let shared_key = [0x55u8; 32];
    let payload_a = encrypted_contact_xpub(&owner, &identifier(0x02), &shared_key);
    let payload_b = encrypted_contact_xpub(&owner, &contact, &shared_key);
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    {
        let p = fixtures::writer(wallet_id, &persister);
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(owner, wallet_id, &p);
        let outgoing = fixtures::request(owner, contact, 100, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 8, payload_b.clone(), 100, 0);
        info.managed_mut(&owner)
            .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
    }
    let register = |payload: Vec<u8>| {
        let iw = iw.clone();
        async move {
            iw.dashpay()
                .register_external_contact_account(
                    &owner,
                    &bare_identity(contact.to_buffer()),
                    &payload,
                    zeroize::Zeroizing::new(shared_key),
                )
                .await
                .unwrap()
        }
    };
    let key = account_key(owner, contact);
    let registrations = |stores: &[(WalletId, PlatformWalletChangeSet)]| {
        stores
            .iter()
            .filter(|(_, cs)| !cs.account_registrations.is_empty())
            .count()
    };

    persister.stores.lock().unwrap().clear();
    assert_eq!(
        register(payload_a.clone()).await,
        ExternalAccountRegistration::Superseded
    );
    assert_eq!(registrations(&persister.stores.lock().unwrap()), 0);
    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        assert!(!info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .contains_key(&key));
    }

    assert_eq!(
        register(payload_b.clone()).await,
        ExternalAccountRegistration::Built
    );
    {
        let stores = persister.stores.lock().unwrap();
        let round = stores
            .iter()
            .map(|(_, cs)| cs)
            .find(|cs| !cs.account_registrations.is_empty())
            .unwrap();
        let bound = round
            .contacts
            .as_ref()
            .and_then(|contacts| contacts.established.values().next())
            .unwrap();
        assert_eq!(bound.external_account_reference, Some(8));
    }
    let b_xpub = {
        let wm = manager.wallet_manager.read().await;
        wm.get_wallet(&wallet_id)
            .unwrap()
            .accounts
            .dashpay_external_accounts[&key]
            .account_xpub
    };

    persister.stores.lock().unwrap().clear();
    assert_eq!(
        register(payload_a).await,
        ExternalAccountRegistration::AlreadyExisted
    );
    assert_eq!(registrations(&persister.stores.lock().unwrap()), 0);

    let (restarted, _, _) =
        reload(reload_snapshot(&manager, wallet_id, owner, 1_000, None).await).await;
    let wm = restarted.wallet_manager.read().await;
    assert_eq!(
        wm.get_wallet(&wallet_id)
            .unwrap()
            .accounts
            .dashpay_external_accounts[&key]
            .account_xpub,
        b_xpub
    );
    let established = wm
        .info(&wallet_id)
        .managed(&owner)
        .dashpay()
        .established_contacts()[&contact]
        .clone();
    assert_eq!(established.external_account_reference, Some(8));
}

#[tokio::test]
async fn should_reset_the_stored_pool_in_the_round_that_registers_an_outbound_account() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let contact = identifier(0x01);
    let shared_key = [0x55u8; 32];
    let original = encrypted_contact_xpub(&owner, &identifier(0x02), &shared_key);
    let rotated = encrypted_contact_xpub(&owner, &contact, &shared_key);
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let established = |account_reference: u32, payload: Vec<u8>| {
        let outgoing = fixtures::request(owner, contact, 100, 0);
        let incoming =
            ContactRequest::new(contact, owner, 0, 0, account_reference, payload, 100, 0);
        EstablishedContact::new(contact, outgoing, incoming)
    };
    {
        let p = fixtures::writer(wallet_id, &persister);
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(owner, wallet_id, &p);
        info.managed_mut(&owner)
            .apply_established_contact(established(7, original.clone()));
    }
    let register = |payload: Vec<u8>| {
        let iw = iw.clone();
        async move {
            iw.dashpay()
                .register_external_contact_account(
                    &owner,
                    &bare_identity(contact.to_buffer()),
                    &payload,
                    zeroize::Zeroizing::new(shared_key),
                )
                .await
                .unwrap()
        }
    };
    let account_type = AccountType::DashpayExternalAccount {
        index: ChildIndex::ZERO,
        user_identity_id: owner.to_buffer(),
        friend_identity_id: contact.to_buffer(),
    };
    let registration_round = || {
        let stores = persister.stores.lock().unwrap();
        let mut rounds = stores
            .iter()
            .map(|(_, cs)| cs)
            .filter(|cs| !cs.account_registrations.is_empty());
        let round = rounds.next().unwrap();
        assert!(rounds.next().is_none());
        let addresses: Vec<_> = round
            .account_address_pools
            .iter()
            .filter(|pool| pool.account_type == account_type)
            .flat_map(|pool| pool.addresses.iter().map(|info| info.address.clone()))
            .collect();
        (round.account_pool_resets.clone(), addresses)
    };

    persister.stores.lock().unwrap().clear();
    assert_eq!(register(original).await, ExternalAccountRegistration::Built);
    let (resets, first_pool) = registration_round();
    assert_eq!(resets, vec![account_type]);
    assert!(!first_pool.is_empty());

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
        info.managed_mut(&owner)
            .apply_established_contact(established(8, rotated.clone()));
        tear_down_stale_external_accounts(wallet, info, &owner, vec![contact]);
    }
    persister.stores.lock().unwrap().clear();
    assert_eq!(register(rotated).await, ExternalAccountRegistration::Built);
    let (resets, rebuilt_pool) = registration_round();
    assert_eq!(resets, vec![account_type]);
    assert!(!rebuilt_pool.is_empty() && rebuilt_pool.iter().all(|a| !first_pool.contains(a)));

    persister.stores.lock().unwrap().clear();
    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    let (resets, _) = registration_round();
    assert!(resets.is_empty());
}

#[tokio::test]
async fn should_register_an_outbound_account_only_once_the_contact_payment_gate_is_free() {
    use crate::wallet::identity::network::contacts::{
        registration_rendezvous, ExternalAccountRegistration,
    };

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let contact = identifier(0x7D);
    let shared_key = [0x55u8; 32];
    let payload = encrypted_contact_xpub(&owner, &contact, &shared_key);
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    {
        let p = fixtures::writer(wallet_id, &persister);
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(owner, wallet_id, &p);
    }
    let registered = || {
        persister
            .stores
            .lock()
            .unwrap()
            .iter()
            .any(|(_, cs)| !cs.account_registrations.is_empty())
    };
    persister.stores.lock().unwrap().clear();

    let contact_identity = bare_identity(contact.to_buffer());
    let dashpay = iw.dashpay();
    let mut registration = std::pin::pin!(dashpay.register_external_contact_account(
        &owner,
        &contact_identity,
        &payload,
        zeroize::Zeroizing::new(shared_key),
    ));

    let payment = iw.persister.lock_contact_payments().await;
    registration_rendezvous::install(contact, 2);
    tokio::select! {
        _ = registration_rendezvous::wait(&contact) => {}
        _ = &mut registration => panic!("the registration finished while the gate was held"),
    }
    registration_rendezvous::remove(&contact);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut registration)
            .await
            .is_err()
    );
    assert!(!registered());
    assert!(iw.core.wallet_manager.try_write().is_ok());

    drop(payment);
    assert_eq!(
        registration.await.unwrap(),
        ExternalAccountRegistration::Built
    );
    assert!(registered());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn competing_outbound_registrations_are_serialized_under_the_write_guard() {
    use crate::wallet::identity::{ContactRequest, EstablishedContact};
    use std::sync::atomic::Ordering;

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let contact = identifier(0x7E);
    let shared_key = [0x55u8; 32];
    let payload = encrypted_contact_xpub(&owner, &contact, &shared_key);
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    {
        let p = fixtures::writer(wallet_id, &persister);
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(owner, wallet_id, &p);
        let outgoing = fixtures::request(owner, contact, 100, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 7, payload.clone(), 100, 0);
        info.managed_mut(&owner)
            .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
    }
    let (release, gate) = std::sync::mpsc::channel::<()>();
    *persister.account_gate.lock().unwrap() = Some(gate);
    persister.stores.lock().unwrap().clear();

    crate::wallet::identity::network::contacts::registration_rendezvous::install(contact, 2);
    let register = || {
        let iw = iw.clone();
        let payload = payload.clone();
        tokio::spawn(async move {
            iw.dashpay()
                .register_external_contact_account(
                    &owner,
                    &bare_identity(contact.to_buffer()),
                    &payload,
                    zeroize::Zeroizing::new(shared_key),
                )
                .await
                .unwrap()
        })
    };
    let first = register();
    let second = register();

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !persister.gate_entered.load(Ordering::SeqCst) {
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        manager.wallet_manager.try_write().is_err() && manager.wallet_manager.try_read().is_err()
    );
    release.send(()).unwrap();

    let mut outcomes = vec![first.await.unwrap(), second.await.unwrap()];
    crate::wallet::identity::network::contacts::registration_rendezvous::remove(&contact);
    outcomes.sort_by_key(|outcome| *outcome == ExternalAccountRegistration::Built);
    assert_eq!(
        outcomes,
        vec![
            ExternalAccountRegistration::AlreadyExisted,
            ExternalAccountRegistration::Built
        ]
    );
    let account_rounds = persister
        .stores
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, cs)| !cs.account_registrations.is_empty())
        .count();
    assert_eq!(account_rounds, 1);
}

#[tokio::test]
async fn a_rejected_rotation_on_a_non_atomic_host_leaves_no_current_marker_on_disk() {
    use crate::wallet::identity::{ContactRequest, EstablishedContact};

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let contact = identifier(0x01);
    let shared_key = [0x55u8; 32];
    let payload_old = encrypted_contact_xpub(&owner, &contact, &shared_key);
    let payload_new = encrypted_contact_xpub(&owner, &identifier(0x02), &shared_key);
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let establish = |reference: u32, payload: Vec<u8>| {
        let iw = iw.clone();
        let persister = Arc::clone(&persister);
        async move {
            let p = WalletPersister::new(wallet_id, persister as _);
            let mut wm = iw.core.wallet_manager.write().await;
            let info = wm.info_mut(&wallet_id);
            if info.identity_manager.managed_identity(&owner).is_none() {
                info.add_owner(owner, wallet_id, &p);
            }
            let managed = info.managed_mut(&owner);
            let marker = managed
                .dashpay()
                .established_contacts()
                .get(&contact)
                .and_then(|c| c.external_account_reference);
            let outgoing = fixtures::request(owner, contact, 100, 0);
            let incoming = ContactRequest::new(contact, owner, 0, 0, reference, payload, 100, 0);
            let mut established = EstablishedContact::new(contact, outgoing, incoming);
            established.external_account_reference = marker;
            managed.apply_established_contact(established);
        }
    };
    let register = |payload: Vec<u8>| {
        let iw = iw.clone();
        async move {
            iw.dashpay()
                .register_external_contact_account(
                    &owner,
                    &bare_identity(contact.to_buffer()),
                    &payload,
                    zeroize::Zeroizing::new(shared_key),
                )
                .await
        }
    };

    establish(7, payload_old.clone()).await;
    assert_eq!(
        register(payload_old).await.unwrap(),
        ExternalAccountRegistration::Built
    );

    establish(8, payload_new.clone()).await;
    {
        let key = account_key(owner, contact);
        let mut wm = manager.wallet_manager.write().await;
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
        wallet.accounts.dashpay_external_accounts.remove(&key);
        info.core_wallet
            .accounts
            .dashpay_external_accounts
            .remove(&key);
    }
    *persister.non_atomic.lock().unwrap() = true;
    *persister.reject_account_rounds.lock().unwrap() = true;
    persister.stores.lock().unwrap().clear();
    assert!(register(payload_new).await.is_err());

    let reached_disk = persister
        .stores
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(_, cs)| cs.contacts.as_ref())
        .flat_map(|contacts| contacts.established.values())
        .any(|established| established.external_account_reference == Some(8));
    assert!(!reached_disk);
    let wm = manager.wallet_manager.read().await;
    let established = wm
        .info(&wallet_id)
        .managed(&owner)
        .dashpay()
        .established_contacts()[&contact]
        .clone();
    assert_eq!(established.external_account_reference, Some(7));
    assert!(external_account_needs_rebuild(&established, true));
}

#[tokio::test]
async fn a_late_completion_never_stamps_a_durable_marker() {
    use crate::wallet::identity::{ContactRequest, EstablishedContact};

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let contact = identifier(0x01);
    let shared_key = [0x55u8; 32];
    let payload = encrypted_contact_xpub(&owner, &contact, &shared_key);
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let set_request = |reference: u32| {
        let iw = iw.clone();
        let persister = Arc::clone(&persister);
        let payload = payload.clone();
        async move {
            let p = WalletPersister::new(wallet_id, persister as _);
            let mut wm = iw.core.wallet_manager.write().await;
            let info = wm.info_mut(&wallet_id);
            if info.identity_manager.managed_identity(&owner).is_none() {
                info.add_owner(owner, wallet_id, &p);
            }
            let managed = info.managed_mut(&owner);
            let marker = managed
                .dashpay()
                .established_contacts()
                .get(&contact)
                .and_then(|c| c.external_account_reference);
            let outgoing = fixtures::request(owner, contact, 100, 0);
            let incoming = ContactRequest::new(contact, owner, 0, 0, reference, payload, 100, 0);
            let mut established = EstablishedContact::new(contact, outgoing, incoming);
            established.external_account_reference = marker;
            managed.apply_established_contact(established);
        }
    };
    let established = || {
        let manager = Arc::clone(&manager);
        async move {
            let wm = manager.wallet_manager.read().await;
            wm.info(&wallet_id)
                .managed(&owner)
                .dashpay()
                .established_contacts()[&contact]
                .clone()
        }
    };

    set_request(7).await;
    assert_eq!(
        iw.dashpay()
            .register_external_contact_account(
                &owner,
                &bare_identity(contact.to_buffer()),
                &payload,
                zeroize::Zeroizing::new(shared_key),
            )
            .await
            .unwrap(),
        ExternalAccountRegistration::Built
    );
    assert_eq!(established().await.external_account_reference, Some(7));

    set_request(8).await;
    {
        let key = account_key(owner, contact);
        let mut wm = manager.wallet_manager.write().await;
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
        wallet.accounts.dashpay_external_accounts.remove(&key);
        info.core_wallet
            .accounts
            .dashpay_external_accounts
            .remove(&key);
    }
    persister.stores.lock().unwrap().clear();

    iw.dashpay()
        .note_external_account_registered(&owner, &contact, &payload)
        .await;
    let after = established().await;
    assert_eq!(after.external_account_reference, Some(7));
    assert!(external_account_needs_rebuild(&after, true));
    let stamped = persister
        .stores
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(_, cs)| cs.contacts.as_ref())
        .flat_map(|contacts| contacts.established.values())
        .any(|row| row.external_account_reference == Some(8));
    assert!(!stamped);

    let (restarted, _, _) =
        reload(reload_snapshot(&manager, wallet_id, owner, 1_000, None).await).await;
    let restored = {
        let wm = restarted.wallet_manager.read().await;
        wm.info(&wallet_id)
            .managed(&owner)
            .dashpay()
            .established_contacts()[&contact]
            .clone()
    };
    assert_eq!(restored.external_account_reference, Some(7));
    assert!(external_account_needs_rebuild(&restored, true));

    set_request(7).await;
    {
        let mut wm = manager.wallet_manager.write().await;
        wm.info_mut(&wallet_id)
            .managed_mut(&owner)
            .established_contact_mut(&contact)
            .unwrap()
            .payment_channel_broken = true;
    }
    iw.dashpay()
        .note_external_account_registered(&owner, &contact, &payload)
        .await;
    let healed = established().await;
    assert!(!healed.payment_channel_broken);
    assert_eq!(healed.external_account_reference, Some(7));
}

#[tokio::test]
async fn outbound_markers_stay_in_memory_where_the_account_is_not_durably_written() {
    use crate::wallet::identity::{ContactRequest, EstablishedContact};

    let (manager, persister, wallet_id) = make_wallet().await;
    *persister.no_account_writer.lock().unwrap() = true;
    let owner = identifier(0xAA);
    let contact = identifier(0x01);
    let shared_key = [0x55u8; 32];
    let payload = encrypted_contact_xpub(&owner, &contact, &shared_key);
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    {
        let p = fixtures::writer(wallet_id, &persister);
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(owner, wallet_id, &p);
        let outgoing = fixtures::request(owner, contact, 100, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 8, payload.clone(), 100, 0);
        let mut established = EstablishedContact::new(contact, outgoing, incoming);
        established.payment_channel_broken = true;
        info.managed_mut(&owner)
            .apply_established_contact(established);
    }
    persister.stores.lock().unwrap().clear();
    assert_eq!(
        iw.dashpay()
            .register_external_contact_account(
                &owner,
                &bare_identity(contact.to_buffer()),
                &payload,
                zeroize::Zeroizing::new(shared_key),
            )
            .await
            .unwrap(),
        ExternalAccountRegistration::Built
    );
    // This store may keep the contact's row of a round whose account it rejected. The row must not
    // say the channel works before the account is stored.
    let clears_the_mark = |persister: &RecordingPersister| {
        persister
            .stores
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(_, cs)| cs.contacts.as_ref())
            .flat_map(|contacts| contacts.established.values())
            .any(|row| !row.payment_channel_broken)
    };
    assert!(!clears_the_mark(&persister));
    iw.dashpay()
        .note_external_account_registered(&owner, &contact, &payload)
        .await;
    assert!(clears_the_mark(&persister));

    let established = {
        let wm = manager.wallet_manager.read().await;
        wm.info(&wallet_id)
            .managed(&owner)
            .dashpay()
            .established_contacts()[&contact]
            .clone()
    };
    assert_eq!(established.external_account_reference, Some(8));
    let marked_rows = persister
        .stores
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(_, cs)| cs.contacts.as_ref())
        .flat_map(|contacts| contacts.established.values())
        .filter(|row| row.external_account_reference.is_some())
        .count();
    assert_eq!(marked_rows, 0);

    let snapshot = Arc::new(reload_snapshot(&manager, wallet_id, owner, 1_000, None).await);
    let sdk = fixtures::mock_sdk();
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let restarted = {
        let host = Arc::new(NonAtomicHost(Arc::clone(&snapshot)));
        let manager = Arc::new(PlatformWalletManager::new(sdk, host, handler));
        manager.load_from_persistor().await.unwrap();
        let wm = manager.wallet_manager.read().await;
        wm.info(&wallet_id)
            .managed(&owner)
            .dashpay()
            .established_contacts()[&contact]
            .clone()
    };
    assert_eq!(restarted.external_account_reference, None);
    assert!(external_account_needs_rebuild(&restarted, true));
}

async fn wallet_with_a_marked_outbound_account() -> (
    Arc<PlatformWalletManager<RecordingPersister>>,
    WalletId,
    Identifier,
    Identifier,
    key_wallet::account::account_collection::DashpayAccountKey,
) {
    use crate::wallet::identity::{ContactRequest, EstablishedContact};

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let contact = identifier(0x01);
    let shared_key = [0x55u8; 32];
    let encrypted = encrypted_contact_xpub(&owner, &contact, &shared_key);
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    {
        let p = fixtures::writer(wallet_id, &persister);
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(owner, wallet_id, &p);
        let outgoing = fixtures::request(owner, contact, 100, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 7, encrypted.clone(), 100, 0);
        info.managed_mut(&owner)
            .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
    }
    iw.dashpay()
        .register_external_contact_account(
            &owner,
            &bare_identity(contact.to_buffer()),
            &encrypted,
            zeroize::Zeroizing::new(shared_key),
        )
        .await
        .unwrap();
    iw.dashpay()
        .note_external_account_registered(&owner, &contact, &encrypted)
        .await;
    let key = account_key(owner, contact);
    (manager, wallet_id, owner, contact, key)
}

#[tokio::test]
async fn a_restored_marker_is_not_trusted_over_a_pool_its_current_xpub_does_not_derive() {
    let (manager, wallet_id, owner, contact, key) = wallet_with_a_marked_outbound_account().await;

    for (rotated, marker) in [(false, Some(7)), (true, None)] {
        let mut snapshot = reload_snapshot(&manager, wallet_id, owner, 1_000, None).await;
        if rotated {
            snapshot
                .wallet
                .accounts
                .dashpay_external_accounts
                .get_mut(&key)
                .unwrap()
                .account_xpub = test_receiving_xpub(&contact, &owner);
        }
        let (restarted, _, _) = reload(snapshot).await;
        let wm = restarted.wallet_manager.read().await;
        let established = wm
            .info(&wallet_id)
            .managed(&owner)
            .dashpay()
            .established_contacts()[&contact]
            .clone();
        assert_eq!(
            established.external_account_reference, marker,
            "rotated: {rotated}"
        );
        assert_eq!(external_account_needs_rebuild(&established, true), rotated);
    }
}

#[tokio::test]
async fn restored_pools_are_validated_only_where_a_marker_could_be_trusted() {
    use crate::manager::pool_validations_on_this_thread as validations;

    let (manager, wallet_id, owner, contact, key) = wallet_with_a_marked_outbound_account().await;
    let snapshot = |marker: bool| {
        let manager = Arc::clone(&manager);
        async move {
            let mut snapshot = reload_snapshot(&manager, wallet_id, owner, 1_000, None).await;
            snapshot
                .wallet
                .accounts
                .dashpay_external_accounts
                .get_mut(&key)
                .unwrap()
                .account_xpub = test_receiving_xpub(&contact, &owner);
            if !marker {
                snapshot
                    .identities
                    .get_mut(&0)
                    .unwrap()
                    .established_contact_mut(&contact)
                    .unwrap()
                    .external_account_reference = None;
            }
            snapshot
        }
    };
    let before = validations();
    let _ = reload(snapshot(false).await).await;
    assert_eq!(validations(), before);

    let before = validations();
    let host = Arc::new(NonAtomicHost(Arc::new(snapshot(true).await)));
    let sdk = fixtures::mock_sdk();
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let restarted = Arc::new(PlatformWalletManager::new(sdk, host, handler));
    restarted.load_from_persistor().await.unwrap();
    assert_eq!(validations(), before);
    {
        let wm = restarted.wallet_manager.read().await;
        assert_eq!(
            wm.info(&wallet_id)
                .managed(&owner)
                .dashpay()
                .established_contacts()[&contact]
                .external_account_reference,
            None
        );
    }

    let before = validations();
    let _ = reload(snapshot(true).await).await;
    assert!(validations() > before);
}

/// [`ReloadPersister`] behind a backend whose `store` can be made to fail transiently.
struct RefusingHost {
    inner: Arc<ReloadPersister>,
    fail_stores: std::sync::atomic::AtomicBool,
}

impl PlatformWalletPersistence for RefusingHost {
    fn stores_dashpay_backfill(&self) -> bool {
        true
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        PersistenceCapabilities::ATOMIC_CHANGESETS
    }

    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if self.fail_stores.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Transient,
                "injected store failure",
            ));
        }
        self.inner.store(wallet_id, changeset)
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        self.inner.load()
    }
}

#[tokio::test]
async fn a_replaced_record_is_stored_before_publishing() {
    let (donor, donor_persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let contact = identifier(0xBB);
    establish_receival_contact(
        &donor,
        &donor_persister,
        wallet_id,
        owner,
        contact,
        200,
        200,
    )
    .await;
    let mut record = crate::changeset::DashPayBackfillRecord::default();
    record.record_pass(800, None, [(owner, contact, 0, 200)]);
    let snapshot = Arc::new(reload_snapshot(&donor, wallet_id, owner, 800, Some(record)).await);
    drop(donor);
    let host = Arc::new(RefusingHost {
        inner: Arc::clone(&snapshot),
        fail_stores: std::sync::atomic::AtomicBool::new(true),
    });
    let manager_over = |host: &Arc<RefusingHost>| {
        let sdk = fixtures::mock_sdk();
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        Arc::new(PlatformWalletManager::new(sdk, Arc::clone(host), handler))
    };

    let manager = manager_over(&host);
    let error = match manager.load_from_persistor().await {
        Ok(_) => panic!("the replacement did not commit, so the wallet is not published"),
        Err(error) => error,
    };
    assert_matches!(
            &error,
            crate::error::PlatformWalletError::PersisterStore(source)
                if source.kind() == Some(PersistenceErrorKind::Transient));
    assert!(manager.get_wallet(&wallet_id).await.is_none());

    host.fail_stores
        .store(false, std::sync::atomic::Ordering::SeqCst);
    snapshot.stores.lock().unwrap().clear();
    let manager = manager_over(&host);
    manager.load_from_persistor().await.unwrap();
    first_store_is_an_empty_record(&snapshot.stores.lock().unwrap());
}

#[tokio::test]
async fn loading_a_covering_record_below_the_hosts_cursor_writes_the_loaded_cursor_with_it() {
    let (donor, donor_persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let contact = identifier(0xBB);
    establish_receival_contact(
        &donor,
        &donor_persister,
        wallet_id,
        owner,
        contact,
        200,
        200,
    )
    .await;
    let mut record = crate::changeset::DashPayBackfillRecord::default();
    record.record_pass(800, None, [(owner, contact, 0, 200)]);
    let snapshot = reload_snapshot(&donor, wallet_id, owner, 800, Some(record.clone())).await;
    drop(donor);

    let host = Arc::new(snapshot);
    let sdk = fixtures::mock_sdk();
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
    manager.durable_cursors.lock().await.insert(
        wallet_id,
        crate::changeset::DurableCursor {
            height: 1_000,
            advance_epoch: Some(2),
        },
    );
    manager.load_from_persistor().await.unwrap();

    {
        let stores = host.stores.lock().unwrap();
        let (_, first) = stores.first().unwrap();
        assert_eq!(first.dashpay_backfill.as_ref(), Some(&record));
        let core = first.core.as_ref().unwrap();
        assert_eq!(core.synced_height, Some(800));
        assert!(core.synced_height_is_rewind);
    }
    assert_eq!(
        manager
            .durable_cursors
            .lock()
            .await
            .get(&wallet_id)
            .copied(),
        Some(DurableCursor::at(800))
    );
    let wm = manager.wallet_manager.read().await;
    assert_eq!(
        wm.info(&wallet_id).dashpay_backfill.unpersisted_cursor,
        None
    );
}

#[tokio::test]
async fn a_recreated_wallet_seeds_from_the_cursor_a_predecessor_left_not_the_snapshot() {
    let (manager, _host, _recreated, wallet_id) = recreate_on_host_at(
        Default::default(),
        100,
        Some(crate::changeset::DurableCursor {
            height: 1_000,
            advance_epoch: Some(2),
        }),
    )
    .await;
    assert_eq!(
        manager
            .durable_cursors
            .lock()
            .await
            .get(&wallet_id)
            .map(|cursor| cursor.height),
        Some(1_000)
    );
    let wm = manager.wallet_manager.read().await;
    assert_eq!(
        wm.info(&wallet_id).dashpay_backfill.unpersisted_cursor,
        Some(100)
    );
}

#[tokio::test]
async fn a_leftover_cursor_entry_wins_without_a_host_row_and_the_lower_built_cursor_is_owed() {
    let (donor, _, wallet_id) = make_wallet().await;
    drop(donor);
    let persister = Arc::new(RecordingPersister::default()); // `load` returns no rows
    let sdk = fixtures::mock_sdk();
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        handler,
    ));
    let entry = crate::changeset::DurableCursor {
        height: 1_000,
        advance_epoch: Some(2),
    };
    manager
        .durable_cursors
        .lock()
        .await
        .insert(wallet_id, entry);
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(101),
        )
        .await
        .unwrap();
    assert_eq!(wallet.wallet_id(), wallet_id);
    assert_eq!(
        manager
            .durable_cursors
            .lock()
            .await
            .get(&wallet_id)
            .copied(),
        Some(entry)
    );
    let wm = manager.wallet_manager.read().await;
    assert_eq!(
        wm.info(&wallet_id).dashpay_backfill.unpersisted_cursor,
        Some(100)
    );
}

#[tokio::test]
async fn loading_a_wallet_owes_a_loaded_cursor_below_the_one_a_predecessor_left() {
    let (donor, _, wallet_id) = make_wallet().await;
    let (wallet, mut managed) = {
        let wm = donor.wallet_manager.read().await;
        (
            wm.get_wallet(&wallet_id).unwrap().clone(),
            wm.info(&wallet_id).core_wallet.clone(),
        )
    };
    drop(donor);
    managed.metadata.synced_height = 100;
    let host = Arc::new(ReloadPersister {
        wallet,
        managed,
        identities: BTreeMap::new(),
        backfill: Default::default(),
        stores: Mutex::default(),
    });
    let sdk = fixtures::mock_sdk();
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
    manager.durable_cursors.lock().await.insert(
        wallet_id,
        crate::changeset::DurableCursor {
            height: 1_000,
            advance_epoch: Some(2),
        },
    );
    manager.load_from_persistor().await.unwrap();
    assert_eq!(
        manager
            .durable_cursors
            .lock()
            .await
            .get(&wallet_id)
            .map(|cursor| cursor.height),
        Some(1_000)
    );
    let wm = manager.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    assert_eq!(info.core_wallet.metadata.synced_height, 100);
    assert_eq!(info.dashpay_backfill.unpersisted_cursor, Some(100));
}

#[tokio::test]
async fn coverage_for_a_removed_receival_account_is_pruned_and_stored() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let dashpay = wallet.test_dashpay();
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), Some(100));

    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.core_wallet
            .accounts
            .dashpay_receival_accounts
            .remove(&account_key(owner, contact));
    }
    persister.stores.lock().unwrap().clear();
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), None);
    {
        let stores = persister.stores.lock().unwrap();
        let round = last_stored_record(&stores).unwrap();
        assert!(round.dashpay_backfill.as_ref().unwrap().is_empty());
    }
    let wm = manager.wallet_manager.read().await;
    assert!(wm.info(&wallet_id).dashpay_backfill.is_empty());
}

#[tokio::test]
async fn receival_registration_invalidates_in_flight_scans() {
    let (manager, _persister, wallet_id, owner, contact) = payment_pair().await;
    let generation = |wm: &WalletManager<PlatformWalletInfo>| {
        WalletInfoInterface::account_generation(wm.info(&wallet_id))
    };
    let before = generation(&*manager.wallet_manager.read().await);
    let wallet = manager.registered_wallet(&wallet_id).await;
    wallet
        .test_dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    let wm = manager.wallet_manager.read().await;
    assert_ne!(generation(&wm), before);
    assert_eq!(
        key_wallet_manager::WalletInterface::wallet_account_generation(&*wm, &wallet_id),
        generation(&wm)
    );
}

#[tokio::test]
async fn a_panicking_record_store_leaves_no_coverage_and_keeps_the_cursor_it_owed() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let first = identifier(0xBB);
    let later = identifier(0xCC);
    establish_receival_contact(&manager, &persister, wallet_id, owner, first, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    persister.stores.lock().unwrap().clear();
    *persister.panic_next_store.lock().unwrap() = true;

    let wallet = manager.registered_wallet(&wallet_id).await;
    let panicking = {
        let wallet = Arc::clone(&wallet);
        tokio::spawn(async move { wallet.test_dashpay().reconcile_dashpay_rescan().await })
    };
    assert!(panicking.await.expect_err("the store panicked").is_panic());
    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        assert!(info
            .dashpay_backfill
            .covered_from(&owner, &first, 0)
            .is_none());
        assert_eq!(info.dashpay_backfill.unpersisted_cursor, Some(100));
        assert_eq!(
            manager
                .durable_cursors
                .lock()
                .await
                .get(&wallet_id)
                .map(|cursor| cursor.height),
            Some(1_000)
        );
    }

    establish_receival_contact(&manager, &persister, wallet_id, owner, later, 200, 200).await;
    persister.stores.lock().unwrap().clear();
    rescan(&wallet).await;
    let stores = persister.stores.lock().unwrap();
    let round = last_stored_record(&stores).unwrap();
    let core = round.core.as_ref().unwrap();
    assert_eq!(core.synced_height, Some(100));
    assert!(core.synced_height_is_rewind);
    let record = round.dashpay_backfill.as_ref().unwrap();
    assert_eq!(record.covered_from(&owner, &first, 0), Some(100));
    assert_eq!(record.covered_from(&owner, &later, 0), Some(200));
}

#[tokio::test]
async fn a_failed_record_round_is_retried_with_the_cursor_it_owed() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let first = identifier(0xBB);
    let later = identifier(0xCC);
    establish_receival_contact(&manager, &persister, wallet_id, owner, first, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    persister.stores.lock().unwrap().clear();
    *persister.fail_stores.lock().unwrap() = true;

    let wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&wallet).await, Some(100));
    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        assert_eq!(info.core_wallet.synced_height(), 100);
        assert!(info
            .dashpay_backfill
            .covered_from(&owner, &first, 0)
            .is_none());
        assert_eq!(info.dashpay_backfill.unpersisted_cursor, Some(100));
        assert!(!info
            .managed(&owner)
            .dashpay()
            .rescan_triggered
            .contains(&first));
    }

    *persister.fail_stores.lock().unwrap() = false;
    establish_receival_contact(&manager, &persister, wallet_id, owner, later, 200, 200).await;
    persister.stores.lock().unwrap().clear();
    assert_eq!(rescan(&wallet).await, None);
    {
        let stores = persister.stores.lock().unwrap();
        let round = last_stored_record(&stores).unwrap();
        assert_eq!(
            round.core.as_ref().and_then(|core| core.synced_height),
            Some(100)
        );
        let record = round.dashpay_backfill.as_ref().unwrap();
        assert_eq!(record.covered_from(&owner, &first, 0), Some(100));
        assert_eq!(record.covered_from(&owner, &later, 0), Some(200));
        assert_eq!((record.floor, record.rewound_from), (100, 1_000));
        assert!(record.is_pending(100));
        assert!(round.core.as_ref().unwrap().synced_height_is_rewind);
    }
    let wm = manager.wallet_manager.read().await;
    assert_eq!(
        wm.info(&wallet_id).dashpay_backfill.unpersisted_cursor,
        None
    );
}

#[tokio::test]
async fn a_marked_contact_whose_checkpoint_dropped_is_rewound_not_recorded_lower() {
    use crate::wallet::identity::EstablishedContact;

    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&wallet).await, Some(100));
    set_synced_height(&manager, wallet_id, 400).await;
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        let outgoing = fixtures::request(owner, contact, 50, 0);
        let incoming = fixtures::request(contact, owner, 100, 0);
        let managed = info.managed_mut(&owner);
        managed.apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        assert!(managed.dashpay().rescan_triggered.contains(&contact));
    }
    persister.stores.lock().unwrap().clear();
    assert_eq!(rescan(&wallet).await, Some(50));
    assert_eq!(synced_height(&manager, wallet_id).await, 50);
    let stores = persister.stores.lock().unwrap();
    let round = last_stored_record(&stores).unwrap();
    assert_eq!(
        round.core.as_ref().and_then(|core| core.synced_height),
        Some(50)
    );
    let record = round.dashpay_backfill.as_ref().unwrap();
    assert_eq!(record.covered_from(&owner, &contact, 0), Some(50));
    assert_eq!((record.floor, record.rewound_from), (50, 1_000));
}

#[tokio::test]
async fn a_latched_persistence_fault_keeps_the_record_off_disk() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    wallet
        .identity()
        .operations
        .sync_fault
        .store(true, std::sync::atomic::Ordering::Relaxed);
    persister.stores.lock().unwrap().clear();

    assert_eq!(rescan(&wallet).await, Some(100));
    assert!(persister.stores.lock().unwrap().is_empty());
    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        assert_eq!(info.core_wallet.synced_height(), 100);
        assert_eq!(
            info.dashpay_backfill.covered_from(&owner, &contact, 0),
            Some(100)
        );
        assert_eq!(info.dashpay_backfill.unpersisted_cursor, Some(100));
    }

    // The rescan climbs back past the contact in memory; the latched
    // adapter records no durable advance. Later sweeps must not rewind to
    // the contact again.
    {
        let mut wm = manager.wallet_manager.write().await;
        wm.info_mut(&wallet_id)
            .core_wallet
            .update_synced_height(1_000);
    }
    for _ in 0..2 {
        assert_eq!(rescan(&wallet).await, None);
    }
    assert!(persister.stores.lock().unwrap().is_empty());
    let wm = manager.wallet_manager.read().await;
    assert_eq!(wm.info(&wallet_id).core_wallet.synced_height(), 1_000);
}

#[tokio::test]
async fn a_permanently_refused_record_is_kept_for_the_session_without_rewinding_again() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    persister.stores.lock().unwrap().clear();
    *persister.refuse_stores.lock().unwrap() = true;

    let wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&wallet).await, Some(100));
    assert_eq!(
        persister
            .refused_attempts
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    {
        let wm = manager.wallet_manager.read().await;
        let record = &wm.info(&wallet_id).dashpay_backfill;
        assert_eq!(record.covered_from(&owner, &contact, 0), Some(100));
        assert_eq!(record.unpersisted_cursor, Some(100));
        assert!(record.store_refused);
    }

    for height in [400, 700, 1_000] {
        {
            let mut wm = manager.wallet_manager.write().await;
            wm.info_mut(&wallet_id)
                .core_wallet
                .update_synced_height(height);
        }
        assert_eq!(
            rescan(&wallet).await,
            None,
            "no rewind at {height} for a contact this session already backfilled"
        );
    }
    assert_eq!(
        persister
            .refused_attempts
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert!(persister.stores.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_rewind_above_the_hosts_cursor_writes_no_cursor() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 800, 800).await;
    set_synced_height(&manager, wallet_id, 100).await;
    {
        let wallet = manager.registered_wallet(&wallet_id).await;
        let mut wm = wallet.identity().core.wallet_manager.write().await;
        wm.info_mut(&wallet_id)
            .core_wallet
            .update_synced_height(1_000);
    }
    persister.stores.lock().unwrap().clear();

    let wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&wallet).await, Some(800));
    {
        let stores = persister.stores.lock().unwrap();
        let round = last_stored_record(&stores).unwrap();
        assert!(round.core.is_none());
        assert_eq!(
            round
                .dashpay_backfill
                .as_ref()
                .unwrap()
                .covered_from(&owner, &contact, 0),
            Some(800)
        );
    }
    assert_eq!(
        manager
            .durable_cursors
            .lock()
            .await
            .get(&wallet_id)
            .map(|cursor| cursor.height),
        Some(100)
    );
}

#[tokio::test]
async fn a_manual_rescan_reset_rides_the_next_record_round() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    {
        let manager = Arc::clone(&manager);
        tokio::task::spawn_blocking(move || {
            assert!(manager.spv_rescan_filters_blocking(&wallet_id, 100));
        })
        .await
        .unwrap();
    }
    assert_eq!(synced_height(&manager, wallet_id).await, 100);
    assert_eq!(rewind_epoch(&manager, wallet_id).await, 1);
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 200, 200).await;
    persister.stores.lock().unwrap().clear();

    let wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&wallet).await, None);
    let stores = persister.stores.lock().unwrap();
    let round = last_stored_record(&stores).unwrap();
    let core = round.core.as_ref().unwrap();
    assert_eq!(core.synced_height, Some(100));
    assert!(core.synced_height_is_rewind);
    assert_eq!(
        round
            .dashpay_backfill
            .as_ref()
            .unwrap()
            .covered_from(&owner, &contact, 0),
        Some(200)
    );
}

async fn reset_then_climb(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
    from: u32,
    to: u32,
    host_epoch: u64,
) {
    {
        let manager = Arc::clone(manager);
        tokio::task::spawn_blocking(move || {
            assert!(manager.spv_rescan_filters_blocking(&wallet_id, from));
        })
        .await
        .unwrap();
    }
    let mut durable = manager.durable_cursors.lock().await;
    let mut wm = manager.wallet_manager.write().await;
    wm.info_mut(&wallet_id).core_wallet.update_synced_height(to);
    durable.insert(
        wallet_id,
        crate::changeset::DurableCursor {
            height: to,
            advance_epoch: Some(host_epoch),
        },
    );
}

#[tokio::test]
async fn an_owed_cursor_the_host_has_climbed_past_is_dropped_not_written() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    reset_then_climb(&manager, wallet_id, 100, 1_000, 1).await;
    assert_eq!(rewind_epoch(&manager, wallet_id).await, 1);

    establish_receival_contact(
        &manager, &persister, wallet_id, owner, contact, 1_200, 1_200,
    )
    .await;
    persister.stores.lock().unwrap().clear();
    let wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&wallet).await, None);
    {
        let stores = persister.stores.lock().unwrap();
        let round = last_stored_record(&stores).unwrap();
        assert!(
            round.core.is_none(),
            "no stale reset cursor rides the round: {:?}",
            round.core.as_ref().and_then(|core| core.synced_height)
        );
    }
    let wm = manager.wallet_manager.read().await;
    let record = &wm.info(&wallet_id).dashpay_backfill;
    assert_eq!(record.unpersisted_cursor, None);
    assert_eq!(record.covered_from(&owner, &contact, 0), Some(1_200));
}

#[tokio::test]
async fn an_owed_cursor_is_still_paid_when_the_host_only_advanced_before_the_reset() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    reset_then_climb(&manager, wallet_id, 100, 100, 0).await;
    manager
        .durable_cursors
        .lock()
        .await
        .get_mut(&wallet_id)
        .unwrap()
        .height = 1_000;

    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 200, 200).await;
    persister.stores.lock().unwrap().clear();
    let wallet = manager.registered_wallet(&wallet_id).await;
    rescan(&wallet).await;
    let stores = persister.stores.lock().unwrap();
    let round = last_stored_record(&stores).unwrap();
    let core = round.core.as_ref().unwrap();
    assert_eq!(core.synced_height, Some(100));
    assert!(core.synced_height_is_rewind);
}

#[tokio::test]
async fn should_rescan_a_new_contacts_blocks_after_a_restart_that_follows_a_chain_truncation() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    follow_fork_after_the_host_accepted(&manager, wallet_id, 1_000, 999).await;
    assert_eq!(synced_height(&manager, wallet_id).await, 999);

    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 999, 999).await;
    persister.stores.lock().unwrap().clear();
    let wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&wallet).await, None);
    let round = {
        let stores = persister.stores.lock().unwrap();
        last_stored_record(&stores).unwrap().clone()
    };
    let record = round.dashpay_backfill.clone().unwrap();
    assert_eq!(record.covered_from(&owner, &contact, 0), Some(999));

    let host_cursor = manager.durable_cursors.lock().await[&wallet_id].height;
    let snapshot = reload_snapshot(&manager, wallet_id, owner, host_cursor, Some(record)).await;
    let (restarted, _, _) = reload(snapshot).await;
    restarted
        .registered_wallet(&wallet_id)
        .await
        .test_dashpay()
        .reconcile_dashpay_rescan()
        .await
        .unwrap();
    assert_eq!(synced_height_of(&restarted, wallet_id).await, 999);

    let core = round.core.as_ref().unwrap();
    assert_eq!(core.synced_height, Some(999));
    assert!(core.synced_height_is_rewind);
}

#[tokio::test]
async fn a_chain_truncation_alone_is_owed_to_the_next_record_round() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    set_synced_height(&manager, wallet_id, 400).await;
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 500, 500).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let dashpay = wallet.test_dashpay();
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), None);
    follow_fork_after_the_host_accepted(&manager, wallet_id, 1_000, 999).await;
    persister.stores.lock().unwrap().clear();

    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), None);
    let stores = persister.stores.lock().unwrap();
    let round = last_stored_record(&stores).unwrap();
    let core = round.core.as_ref().unwrap();
    assert_eq!(core.synced_height, Some(999));
    assert!(core.synced_height_is_rewind);
    assert_eq!(
        round
            .dashpay_backfill
            .as_ref()
            .unwrap()
            .covered_from(&owner, &contact, 0),
        Some(500)
    );
}

#[tokio::test]
async fn a_new_branch_advance_the_host_accepted_pays_a_chain_truncations_debt() {
    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    follow_fork_after_the_host_accepted(&manager, wallet_id, 1_000, 999).await;
    let epoch = rewind_epoch(&manager, wallet_id).await;
    {
        let mut durable = manager.durable_cursors.lock().await;
        let mut wm = manager.wallet_manager.write().await;
        wm.info_mut(&wallet_id)
            .core_wallet
            .update_synced_height(1_002);
        durable.insert(
            wallet_id,
            crate::changeset::DurableCursor {
                height: 1_002,
                advance_epoch: Some(epoch),
            },
        );
    }

    establish_receival_contact(
        &manager, &persister, wallet_id, owner, contact, 1_100, 1_100,
    )
    .await;
    persister.stores.lock().unwrap().clear();
    let wallet = manager.registered_wallet(&wallet_id).await;
    assert_eq!(rescan(&wallet).await, None);
    let stores = persister.stores.lock().unwrap();
    let round = last_stored_record(&stores).unwrap();
    assert!(
        round.core.is_none(),
        "no paid truncation cursor rides the round: {:?}",
        round.core.as_ref().and_then(|core| core.synced_height)
    );
}

async fn follow_fork_after_the_host_accepted(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
    tip: u32,
    fork: u32,
) {
    use dashcore::ephemerealdata::chain_lock::ChainLock;
    use key_wallet_manager::WalletInterface;
    {
        let mut durable = manager.durable_cursors.lock().await;
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.core_wallet.metadata.last_processed_height = tip;
        info.core_wallet.update_synced_height(tip);
        info.apply_chain_lock(ChainLock::dummy(fork));
        durable.insert(
            wallet_id,
            crate::changeset::DurableCursor {
                height: tip,
                advance_epoch: Some(info.rewind_barrier.epoch()),
            },
        );
    }
    WalletInterface::truncate_above(&mut *manager.wallet_manager.write().await, fork)
        .expect("a fork at the chain lock is followed");
}

async fn synced_height_of(
    manager: &Arc<PlatformWalletManager<ReloadPersister>>,
    wallet_id: WalletId,
) -> u32 {
    let wm = manager.wallet_manager.read().await;
    wm.info(&wallet_id).core_wallet.synced_height()
}

#[tokio::test]
async fn confirm_flips_sent_payment_pending_to_confirmed() {
    use crate::wallet::identity::types::dashpay::payment::{
        PaymentDirection, PaymentEntry, PaymentStatus,
    };

    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    let txid = "a".repeat(64);

    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();

    let p = fixtures::writer(wallet_id, &persister);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(identifier(0xAA), wallet_id, &p);
        info.managed_mut(&owner)
            .record_dashpay_payment(
                txid.clone(),
                PaymentEntry::new_sent(contact, 50_000, Some("dinner".into())),
                &p,
            )
            .unwrap();
    }

    async fn read_entry(
        iw: &IdentityWallet<SpvBroadcaster>,
        wallet_id: &WalletId,
        owner: &Identifier,
        txid: &str,
    ) -> PaymentEntry {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(wallet_id);
        info.managed(owner)
            .dashpay()
            .payments
            .get(txid)
            .cloned()
            .unwrap()
    }

    assert_eq!(
        read_entry(iw, &wallet_id, &owner, &txid).await.status,
        PaymentStatus::Pending
    );

    super::confirm_sent_payment_by_txid(iw.core.ledger(), &p, &txid, 0).await;
    let entry = read_entry(iw, &wallet_id, &owner, &txid).await;
    assert_eq!(entry.status, PaymentStatus::Confirmed);
    assert_eq!(entry.direction, PaymentDirection::Sent);
    assert_eq!(entry.amount_duffs, 50_000);
    assert_eq!(entry.memo.as_deref(), Some("dinner"));

    super::confirm_sent_payment_by_txid(iw.core.ledger(), &p, &txid, 0).await;
    assert_eq!(
        read_entry(iw, &wallet_id, &owner, &txid).await.status,
        PaymentStatus::Confirmed
    );
}

/// The records of a store that is behind the wallet may be of blocks a fork has dropped.
#[tokio::test]
async fn should_read_no_payment_evidence_from_a_store_that_is_behind_the_wallet() {
    use crate::wallet::identity::types::dashpay::payment::PaymentEntry;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let p = fixtures::writer(wallet_id, &persister);
    let record = TransactionRecord::new(
        fixtures::transaction(2, Vec::new(), Vec::new()),
        fixtures::BIP44,
        TransactionContext::InBlock(BlockInfo::new(100, BlockHash::all_zeros(), 0)),
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        0,
    );
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(identifier(0xAA), wallet_id, &p);
        info.managed_mut(&identifier(0xAA))
            .record_dashpay_payment(
                record.txid.to_string(),
                PaymentEntry::new_sent(identifier(0xBB), 1, None),
                &p,
            )
            .unwrap();
    }
    persister
        .records
        .lock()
        .unwrap()
        .insert(record.txid, record);

    // Owed, then refused for good: the store never catches up, and takes later writes again.
    for refusal in [PersistenceErrorKind::Transient, PersistenceErrorKind::Fatal] {
        *persister.store_failure_kind.lock().unwrap() = Some(PersistenceErrorKind::Transient);
        *persister.allow_stores_then_fail.lock().unwrap() = Some(0);
        wallet
            .persister()
            .store_or_owe(PlatformWalletChangeSet {
                core: Some(crate::changeset::CoreChangeSet {
                    last_processed_height: Some(1),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .unwrap_err();
        *persister.store_failure_kind.lock().unwrap() = Some(refusal);
        assert_eq!(iw.dashpay().reconcile_sent_payments().await.unwrap(), 0);
        *persister.allow_stores_then_fail.lock().unwrap() = None;
        if refusal == PersistenceErrorKind::Transient {
            wallet.persister().settle().unwrap();
        }
    }
    assert_eq!(iw.dashpay().reconcile_sent_payments().await.unwrap(), 0);
    assert_eq!(*persister.get_core_tx_record_calls.lock().unwrap(), 0);
}

/// The wallet has left a branch, and the fork has not reached the store yet, or has only just: the
/// payments still wait for the answer.
#[tokio::test]
async fn should_read_no_payment_evidence_before_the_store_has_answered_a_fork() {
    use crate::changeset::core_bridge::RewindBarrier;
    use crate::wallet::identity::types::dashpay::payment::PaymentEntry;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let p = fixtures::writer(wallet_id, &persister);
    let record = TransactionRecord::new(
        fixtures::transaction(2, Vec::new(), Vec::new()),
        fixtures::BIP44,
        TransactionContext::InBlock(BlockInfo::new(100, BlockHash::all_zeros(), 0)),
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        0,
    );
    let barrier = |answer: fn(&mut RewindBarrier)| {
        let manager = Arc::clone(&iw.core.wallet_manager);
        async move { answer(&mut manager.write().await.info_mut(&wallet_id).rewind_barrier) }
    };
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(identifier(0xAA), wallet_id, &p);
        info.managed_mut(&identifier(0xAA))
            .record_dashpay_payment(
                record.txid.to_string(),
                PaymentEntry::new_sent(identifier(0xBB), 1, None),
                &p,
            )
            .unwrap();
    }
    persister
        .records
        .lock()
        .unwrap()
        .insert(record.txid, record);

    barrier(|barrier| barrier.note_truncated()).await;
    assert_eq!(iw.dashpay().reconcile_sent_payments().await.unwrap(), 0);
    assert_eq!(*persister.get_core_tx_record_calls.lock().unwrap(), 0);

    barrier(|barrier| barrier.note_fork_answered()).await;
    assert_eq!(iw.dashpay().reconcile_sent_payments().await.unwrap(), 1);
}

/// The evidence for a confirmation is read before the wallet is locked. A fork in between may have
/// dropped the block it stands on.
#[tokio::test]
async fn should_not_confirm_a_sent_payment_on_evidence_from_before_a_fork() {
    use crate::wallet::identity::types::dashpay::payment::{PaymentEntry, PaymentStatus};

    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    let txid = "a".repeat(64);
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let p = fixtures::writer(wallet_id, &persister);
    let read_at = {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(identifier(0xAA), wallet_id, &p);
        info.managed_mut(&owner)
            .record_dashpay_payment(txid.clone(), PaymentEntry::new_sent(contact, 1, None), &p)
            .unwrap();
        let read_at = info.rewind_barrier.truncations();
        info.core_wallet.metadata.last_processed_height = 101;
        key_wallet_manager::WalletInterface::truncate_above(&mut *wm, 100).unwrap();
        read_at
    };

    assert!(!super::confirm_sent_payment_by_txid(iw.core.ledger(), &p, &txid, read_at).await);

    let wm = iw.core.wallet_manager.read().await;
    let payments = &wm.info(&wallet_id).managed(&owner).dashpay().payments;
    assert_eq!(payments[&txid].status, PaymentStatus::Pending);
}

#[tokio::test]
async fn block_processed_confirms_sent_payment() {
    use dashcore::{BlockHash, TxIn};
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};

    use crate::wallet::identity::types::dashpay::payment::{PaymentEntry, PaymentStatus};

    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;

    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let p = fixtures::writer(wallet_id, &persister);

    let tx = fixtures::transaction(
        2,
        vec![TxIn {
            previous_output: dashcore::OutPoint::new(
                dashcore::Txid::from_byte_array([0x5f; 32]),
                0,
            ),
            ..Default::default()
        }],
        Vec::new(),
    );
    let txid = tx.txid();

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(identifier(0xAA), wallet_id, &p);
        info.managed_mut(&owner)
            .record_dashpay_payment(
                txid.to_string(),
                PaymentEntry::new_sent(contact, 100_000, Some("lunch".into())),
                &p,
            )
            .unwrap();
    }

    let confirmed = TransactionRecord::new(
        tx,
        fixtures::BIP44,
        TransactionContext::InBlock(BlockInfo::new(1_499_050, BlockHash::all_zeros(), 0)),
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        -100_000,
    );
    assert!(confirmed.is_confirmed());

    let event = WalletEvent::BlockProcessed {
        wallet_id,
        height: 1_499_050,
        chain_lock: None,
        inserted: Vec::new(),
        updated: vec![confirmed],
        matured: Vec::new(),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: Vec::new(),
        locked_outpoints: Vec::new(),
    };

    // The payment handler must NOT write a sent-payment verdict: it runs
    // off the lossy broadcast bus, so a verdict it wrote could be lost
    // for good. Running it here first pins that separation — the entry is
    // still `Pending` afterwards.
    crate::wallet::identity::network::run_dashpay_payment_hooks(
        &iw.core.wallet_manager,
        &wallet_id,
        &p,
        &event,
    )
    .await;
    assert_eq!(
        read_status(iw, &wallet_id, &owner, &txid.to_string())
            .await
            .status,
        PaymentStatus::Pending
    );

    sent_payment_verdicts(&iw.core.wallet_manager, &event).await;

    async fn read_status(
        iw: &IdentityWallet<SpvBroadcaster>,
        wallet_id: &WalletId,
        owner: &Identifier,
        txid: &str,
    ) -> PaymentEntry {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(wallet_id);
        info.managed(owner)
            .dashpay()
            .payments
            .get(txid)
            .cloned()
            .unwrap()
    }

    let entry = read_status(iw, &wallet_id, &owner, &txid.to_string()).await;
    assert_eq!(entry.status, PaymentStatus::Confirmed);
    assert_eq!(entry.memo.as_deref(), Some("lunch"));

    sent_payment_verdicts(&iw.core.wallet_manager, &event).await;
    assert_eq!(
        read_status(iw, &wallet_id, &owner, &txid.to_string())
            .await
            .status,
        PaymentStatus::Confirmed
    );

    // A confirmed record arriving only in the `matured` bucket (coinbase
    // maturity) must NOT confirm a payment — `matured` is never a DashPay
    // payment, so it is excluded from the adapter's finality evidence.
    let matured_tx = fixtures::transaction(
        2,
        vec![TxIn {
            previous_output: dashcore::OutPoint::new(
                dashcore::Txid::from_byte_array([0xC0; 32]),
                0,
            ),
            ..Default::default()
        }],
        Vec::new(),
    );
    let matured_txid = matured_tx.txid();
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.managed_mut(&owner)
            .record_dashpay_payment(
                matured_txid.to_string(),
                PaymentEntry::new_sent(contact, 7_000, None),
                &p,
            )
            .unwrap();
    }
    let matured_record = TransactionRecord::new(
        matured_tx,
        fixtures::BIP44,
        TransactionContext::InChainLockedBlock(BlockInfo::new(
            1_499_060,
            BlockHash::all_zeros(),
            0,
        )),
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        -7_000,
    );
    let matured_event = WalletEvent::BlockProcessed {
        wallet_id,
        height: 1_499_060,
        chain_lock: None,
        inserted: Vec::new(),
        updated: Vec::new(),
        matured: vec![matured_record],
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: Vec::new(),
        locked_outpoints: Vec::new(),
    };
    sent_payment_verdicts(&iw.core.wallet_manager, &matured_event).await;
    assert_eq!(
        read_status(iw, &wallet_id, &owner, &matured_txid.to_string())
            .await
            .status,
        PaymentStatus::Pending
    );
}

#[tokio::test]
async fn instant_send_lock_confirms_sent_payment() {
    use crate::wallet::identity::types::dashpay::payment::{PaymentEntry, PaymentStatus};

    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;
    let txid = dashcore::Txid::from([0x5f; 32]);

    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let p = fixtures::writer(wallet_id, &persister);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(identifier(0xAA), wallet_id, &p);
        info.managed_mut(&owner)
            .record_dashpay_payment(
                txid.to_string(),
                PaymentEntry::new_sent(contact, 50_000, None),
                &p,
            )
            .unwrap();
    }

    let event = WalletEvent::TransactionInstantLocked {
        wallet_id,
        txid,
        instant_lock: InstantLock::default(),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    };
    sent_payment_verdicts(&iw.core.wallet_manager, &event).await;

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    let entry = info
        .managed(&owner)
        .dashpay()
        .payments
        .get(&txid.to_string())
        .cloned()
        .unwrap();
    assert_eq!(entry.status, PaymentStatus::Confirmed);
}

#[tokio::test]
async fn instant_send_context_record_confirms_sent_payment() {
    use dashcore::TxIn;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};

    use crate::wallet::identity::types::dashpay::payment::{PaymentEntry, PaymentStatus};

    let (manager, persister, wallet_id, owner, contact) = payment_pair().await;

    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let p = fixtures::writer(wallet_id, &persister);

    let tx = fixtures::transaction(
        2,
        vec![TxIn {
            previous_output: dashcore::OutPoint::new(dashcore::Txid::from([0x5e; 32]), 0),
            ..Default::default()
        }],
        Vec::new(),
    );
    let txid = tx.txid();
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(identifier(0xAA), wallet_id, &p);
        info.managed_mut(&owner)
            .record_dashpay_payment(
                txid.to_string(),
                PaymentEntry::new_sent(contact, 50_000, None),
                &p,
            )
            .unwrap();
    }

    let record = TransactionRecord::new(
        tx,
        fixtures::BIP44,
        TransactionContext::InstantSend(InstantLock::default()),
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        -50_000,
    );
    assert!(!record.is_confirmed());
    let event = WalletEvent::TransactionDetected {
        wallet_id,
        record: Box::new(record),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: Vec::new(),
        locked_outpoints: Vec::new(),
    };
    sent_payment_verdicts(&iw.core.wallet_manager, &event).await;

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    assert_eq!(
        info.managed(&owner)
            .dashpay()
            .payments
            .get(&txid.to_string())
            .unwrap()
            .status,
        PaymentStatus::Confirmed
    );
}

#[tokio::test]
async fn reconcile_sent_payments_confirms_from_persisted_record() {
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};

    use crate::wallet::identity::types::dashpay::payment::{PaymentEntry, PaymentStatus};

    fn tx_record(txid: dashcore::Txid, context: TransactionContext) -> TransactionRecord {
        let tx = fixtures::transaction(2, Vec::new(), Vec::new());
        let mut record = TransactionRecord::new(
            tx,
            fixtures::BIP44,
            context,
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            Vec::new(),
            Vec::new(),
            0,
        );
        record.txid = txid;
        record
    }

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = identifier(0xAA);
    let contact = identifier(0xBB);

    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let p = fixtures::writer(wallet_id, &persister);

    let mined_txid = dashcore::Txid::from([0x21; 32]);
    let mempool_txid = dashcore::Txid::from([0x22; 32]);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(identifier(0xAA), wallet_id, &p);
        let managed = info.managed_mut(&owner);
        managed
            .record_dashpay_payment(
                mined_txid.to_string(),
                PaymentEntry::new_sent(contact, 1_000, None),
                &p,
            )
            .unwrap();
        managed
            .record_dashpay_payment(
                mempool_txid.to_string(),
                PaymentEntry::new_sent(contact, 2_000, None),
                &p,
            )
            .unwrap();
    }
    {
        let mut recs = persister.records.lock().unwrap();
        recs.insert(
            mined_txid,
            tx_record(
                mined_txid,
                TransactionContext::InChainLockedBlock(BlockInfo::new(
                    100,
                    BlockHash::all_zeros(),
                    0,
                )),
            ),
        );
        recs.insert(
            mempool_txid,
            tx_record(mempool_txid, TransactionContext::Mempool),
        );
    }

    *persister.allow_stores_then_fail.lock().unwrap() = Some(0);
    assert_eq!(
        iw.dashpay().reconcile_sent_payments().await.unwrap(),
        0,
        "a confirmation the store refused is rolled back and not counted"
    );
    *persister.allow_stores_then_fail.lock().unwrap() = None;

    let n = iw.dashpay().reconcile_sent_payments().await.unwrap();
    assert_eq!(n, 1);

    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        let managed = info.managed(&owner);
        assert_eq!(
            managed
                .dashpay()
                .payments
                .get(&mined_txid.to_string())
                .unwrap()
                .status,
            PaymentStatus::Confirmed
        );
        assert_eq!(
            managed
                .dashpay()
                .payments
                .get(&mempool_txid.to_string())
                .unwrap()
                .status,
            PaymentStatus::Pending
        );
    }

    assert_eq!(iw.dashpay().reconcile_sent_payments().await.unwrap(), 0);

    *persister.read_error_kind.lock().unwrap() = Some(PersistenceErrorKind::Transient);
    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments()
            .await
            .expect("transient read failure must wait for the next sweep"),
        0
    );

    *persister.read_error_kind.lock().unwrap() = Some(PersistenceErrorKind::Fatal);
    let err = iw.dashpay().reconcile_sent_payments().await.unwrap_err();
    assert_matches!(
        err,
        PlatformWalletError::PersisterLoad(ref source) if !source.is_transient());
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_rebuilds_and_is_idempotent() {
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let history = History::new().await;
    let iw = history.wallet.identity();

    let contact_addresses = history.install_account().await;
    assert!(contact_addresses.len() >= 2);
    let change_address = first_standard_wallet_address(&history.manager, history.wallet_id).await;

    let record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(123, BlockHash::all_zeros(), 0)),
        vec![
            (contact_addresses[0].clone(), 25_000, OutputRole::Sent),
            (change_address, 90_000, OutputRole::Change),
            (contact_addresses[1].clone(), 10_000, OutputRole::Sent),
        ],
    );
    let txid = record.txid;
    history.store(record);

    assert_eq!(reconcile_history(iw).await, 1);

    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(&history.wallet_id);
        let entry = info
            .managed(&history.owner)
            .dashpay()
            .payments
            .get(&txid.to_string())
            .cloned()
            .unwrap();
        assert_eq!(entry.amount_duffs, 35_000);
        assert_eq!(entry.status, PaymentStatus::Confirmed);
    }

    assert_eq!(reconcile_history(iw).await, 0);
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_surfaces_permanent_read_failures() {
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let history = History::new().await;
    let iw = history.wallet.identity();

    let contact_addresses = history.install_account().await;
    let change_address = first_standard_wallet_address(&history.manager, history.wallet_id).await;
    let record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(123, BlockHash::all_zeros(), 0)),
        vec![
            (contact_addresses[0].clone(), 25_000, OutputRole::Sent),
            (change_address, 90_000, OutputRole::Change),
        ],
    );
    history
        .persister
        .records
        .lock()
        .unwrap()
        .insert(record.txid, record);

    *history.persister.read_error_kind.lock().unwrap() = Some(PersistenceErrorKind::Transient);
    assert_eq!(reconcile_history(iw).await, 0);

    *history.persister.read_error_kind.lock().unwrap() = Some(PersistenceErrorKind::Fatal);
    let err = iw
        .dashpay()
        .reconcile_sent_payments_from_tx_history()
        .await
        .unwrap_err();
    assert_matches!(
            err,
            PlatformWalletError::PersisterLoad(ref source) if !source.is_transient());
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_reconstructs_around_an_unreadable_record() {
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let history = History::new().await;
    let iw = history.wallet.identity();

    let contact_addresses = history.install_account().await;
    let change_address = first_standard_wallet_address(&history.manager, history.wallet_id).await;

    let readable = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(123, BlockHash::all_zeros(), 0)),
        vec![
            (contact_addresses[0].clone(), 25_000, OutputRole::Sent),
            (change_address.clone(), 90_000, OutputRole::Change),
        ],
    );
    let corrupt = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(124, BlockHash::all_zeros(), 0)),
        vec![
            (contact_addresses[1].clone(), 30_000, OutputRole::Sent),
            (change_address, 80_000, OutputRole::Change),
        ],
    );
    let readable_txid = readable.txid;
    let corrupt_txid = corrupt.txid;
    assert_ne!(readable_txid, corrupt_txid);
    {
        let mut records = history.persister.records.lock().unwrap();
        records.insert(readable_txid, readable);
        records.insert(corrupt_txid, corrupt);
    }
    history
        .persister
        .permanently_unreadable
        .lock()
        .unwrap()
        .insert(corrupt_txid);

    let err = iw
        .dashpay()
        .reconcile_sent_payments_from_tx_history()
        .await
        .unwrap_err();
    assert_matches!(
            err,
            PlatformWalletError::PersisterLoad(ref source) if !source.is_transient());

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&history.wallet_id);
    let payments = &info.managed(&history.owner).dashpay().payments;
    assert!(payments.contains_key(&readable_txid.to_string()));
    assert!(!payments.contains_key(&corrupt_txid.to_string()));
}

/// The stored records may be of blocks the fork replaced.
#[tokio::test]
async fn should_rebuild_no_payment_from_history_until_the_store_answered_a_fork() {
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let history = History::new().await;
    let iw = history.wallet.identity();
    let contact_address = history.install_account().await.remove(0);
    history.store(tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(55, BlockHash::all_zeros(), 0)),
        vec![(contact_address, 50_000, OutputRole::Sent)],
    ));
    let barrier = async |change: fn(&mut crate::changeset::core_bridge::RewindBarrier)| {
        let mut wm = iw.core.wallet_manager.write().await;
        change(&mut wm.info_mut(&history.wallet_id).rewind_barrier);
    };

    barrier(|barrier| barrier.note_truncated()).await;
    assert_eq!(reconcile_history(iw).await, 0);
    assert_eq!(
        *history
            .persister
            .list_wallet_core_txids_calls
            .lock()
            .unwrap(),
        0
    );

    barrier(|barrier| barrier.note_fork_answered()).await;
    assert_eq!(reconcile_history(iw).await, 1);
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_does_not_overwrite_existing_entry() {
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    use crate::wallet::identity::types::dashpay::payment::{PaymentEntry, PaymentStatus};

    let history = History::new().await;
    let iw = history.wallet.identity();

    let contact_address = history.install_account().await.remove(0);
    let record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(55, BlockHash::all_zeros(), 0)),
        vec![(contact_address, 50_000, OutputRole::Sent)],
    );
    let txid = record.txid;
    history.store(record);

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&history.wallet_id);
        info.managed_mut(&history.owner)
            .record_dashpay_payment(
                txid.to_string(),
                PaymentEntry::new_received(history.contact, 7_500, Some("keep me".into())),
                &history.writer,
            )
            .unwrap();
    }

    assert_eq!(reconcile_history(iw).await, 0);

    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(&history.wallet_id);
        let entry = info
            .managed(&history.owner)
            .dashpay()
            .payments
            .get(&txid.to_string())
            .cloned()
            .unwrap();
        assert_eq!(entry.amount_duffs, 7_500);
        assert_eq!(entry.status, PaymentStatus::Confirmed);
        assert_eq!(entry.memo.as_deref(), Some("keep me"));
    }
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_matches_without_output_details() {
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    use crate::wallet::identity::types::dashpay::payment::PaymentDirection;

    let history = History::new().await;
    let iw = history.wallet.identity();

    let contact_address = history.install_account().await.remove(0);
    let mut record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(77, BlockHash::all_zeros(), 0)),
        vec![(contact_address, 250_000, OutputRole::Sent)],
    );
    record.output_details.clear();
    let txid = record.txid;
    history.store(record);

    assert_eq!(reconcile_history(iw).await, 1);

    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(&history.wallet_id);
        let entry = info
            .managed(&history.owner)
            .dashpay()
            .payments
            .get(&txid.to_string())
            .cloned()
            .unwrap();
        assert_eq!(entry.direction, PaymentDirection::Sent);
        assert_eq!(entry.amount_duffs, 250_000);
        assert_eq!(entry.counterparty_id, history.contact);
    }
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_reconstructs_for_contact_with_received_history() {
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    use crate::wallet::identity::types::dashpay::payment::{
        PaymentDirection, PaymentEntry, PaymentStatus,
    };

    let history = History::new().await;
    let iw = history.wallet.identity();

    let contact_address = history.install_account().await.remove(0);
    let record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(55, BlockHash::all_zeros(), 0)),
        vec![(contact_address, 50_000, OutputRole::Sent)],
    );
    let sent_txid = record.txid;
    history
        .persister
        .records
        .lock()
        .unwrap()
        .insert(sent_txid, record);

    let received_txid = "11".repeat(32);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&history.wallet_id);
        info.managed_mut(&history.owner)
            .record_dashpay_payment(
                received_txid.clone(),
                PaymentEntry::new_received(history.contact, 7_500, None),
                &history.writer,
            )
            .unwrap();
    }

    assert_eq!(reconcile_history(iw).await, 1);

    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(&history.wallet_id);
        let payments = &info.managed(&history.owner).dashpay().payments;
        let entry = payments.get(&sent_txid.to_string()).unwrap();
        assert_eq!(entry.direction, PaymentDirection::Sent);
        assert_eq!(entry.amount_duffs, 50_000);
        assert_eq!(entry.status, PaymentStatus::Confirmed);
        let received = payments.get(&received_txid).unwrap();
        assert_eq!(received.direction, PaymentDirection::Received);
        assert_eq!(received.amount_duffs, 7_500);
    }
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_keeps_mempool_entries_pending() {
    use key_wallet::transaction_checking::TransactionContext;

    let history = History::new().await;
    let iw = history.wallet.identity();

    let contact_address = history.install_account().await.remove(0);
    let record = tx_record_with_outputs(
        TransactionContext::Mempool,
        vec![(contact_address, 11_000, OutputRole::Sent)],
    );
    let txid = record.txid;
    history.store(record);

    assert_eq!(reconcile_history(iw).await, 1);

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&history.wallet_id);
    assert_eq!(
        info.managed(&history.owner)
            .dashpay()
            .payments
            .get(&txid.to_string())
            .unwrap()
            .status,
        PaymentStatus::Pending
    );
}

/// The records are read before the wallet is locked. A fork in between may have dropped the block one
/// stands on, so nothing is rebuilt from them. Once the store has answered the fork, the next sweep
/// reads them again.
#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_rebuilds_nothing_from_before_a_fork() {
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let history = History::new().await;
    let iw = history.wallet.identity();
    let contact_address = history.install_account().await.remove(0);
    history.store(tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(101, BlockHash::all_zeros(), 0)),
        vec![(contact_address, 11_000, OutputRole::Sent)],
    ));
    let (wallet_manager, wallet_id) = (Arc::clone(&iw.core.wallet_manager), history.wallet_id);
    let fork = move || {
        let mut wm = wallet_manager.try_write().unwrap();
        let metadata = &mut wm.info_mut(&wallet_id).core_wallet.metadata;
        metadata.last_processed_height = 101;
        key_wallet_manager::WalletInterface::truncate_above(&mut *wm, 100).unwrap();
    };
    *history.persister.during_next_record_read.lock().unwrap() = Some(Box::new(fork));

    assert_eq!(reconcile_history(iw).await, 0);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let behind = async || {
            let wm = iw.core.wallet_manager.read().await;
            wm.info(&wallet_id).rewind_barrier.store_is_behind_a_fork()
        };
        while behind().await {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the adapter offers the store the fork");
    assert_eq!(reconcile_history(iw).await, 1);
}

/// While the store owes a write it may still hold the blocks a fork replaced.
#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_waits_for_a_store_that_is_behind_the_wallet() {
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let history = History::new().await;
    let iw = history.wallet.identity();
    let contact_address = history.install_account().await.remove(0);
    history.store(tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(101, BlockHash::all_zeros(), 0)),
        vec![(contact_address, 11_000, OutputRole::Sent)],
    ));
    *history.persister.store_failure_kind.lock().unwrap() = Some(PersistenceErrorKind::Transient);
    *history.persister.allow_stores_then_fail.lock().unwrap() = Some(0);
    history
        .wallet
        .persister()
        .store_or_owe(PlatformWalletChangeSet {
            core: Some(crate::changeset::CoreChangeSet {
                last_processed_height: Some(1),
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap_err();

    assert_eq!(reconcile_history(iw).await, 0);
    let listings = *history
        .persister
        .list_wallet_core_txids_calls
        .lock()
        .unwrap();
    assert_eq!(listings, 0);

    *history.persister.allow_stores_then_fail.lock().unwrap() = None;
    assert_eq!(reconcile_history(iw).await, 1);
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_retries_after_empty_enumeration() {
    let history = History::new().await;
    let iw = history.wallet.identity();

    let _ = history.install_account().await;

    for pass in 1..=2 {
        assert_eq!(
            reconcile_history(iw).await,
            0,
            "an empty tx history should produce no reconstructed payments (pass {pass})"
        );
    }
    assert_eq!(
        *history
            .persister
            .list_wallet_core_txids_calls
            .lock()
            .unwrap(),
        2
    );
    assert_eq!(
        *history.persister.get_core_tx_record_calls.lock().unwrap(),
        0
    );
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_crosses_a_full_unused_gap() {
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let history = History::new().await;
    let iw = history.wallet.identity();

    let _ = history.install_account().await;

    let (beyond_gap, materialized_max) = {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&history.wallet_id);
        let key = account_key(history.owner, history.contact);
        let account = info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .get(&key)
            .unwrap();
        let pools = account.managed_account_type().address_pools();
        let pool = *pools.first().unwrap();
        let materialized_max = pool.addresses().keys().copied().max().unwrap_or(0);
        let target = materialized_max + pool.gap_limit() + 1;
        let mut scan = pool.clone();
        let key_source =
            key_wallet::KeySource::Public(test_receiving_xpub(&history.owner, &history.contact));
        scan.generate_addresses(target + 1, &key_source).unwrap();
        (
            scan.addresses().get(&target).unwrap().address.clone(),
            materialized_max,
        )
    };

    let record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(88, BlockHash::all_zeros(), 0)),
        vec![(beyond_gap, 60_000, OutputRole::Sent)],
    );
    let txid = record.txid;
    history.store(record);

    assert_eq!(
        reconcile_history(iw).await,
        1,
        "a payment past a full unused gap (materialized up to {materialized_max}) must still be found"
    );
    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(&history.wallet_id);
        assert_eq!(
            info.managed(&history.owner)
                .dashpay()
                .payments
                .get(&txid.to_string())
                .unwrap()
                .amount_duffs,
            60_000
        );
    }
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_resweeps_when_the_table_changes() {
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let history = History::new().await;
    let iw = history.wallet.identity();

    let addresses = history.install_account().await;
    let own_address = first_standard_wallet_address(&history.manager, history.wallet_id).await;

    let unrelated = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(10, BlockHash::all_zeros(), 0)),
        vec![(own_address, 1_000, OutputRole::Sent)],
    );
    history
        .persister
        .records
        .lock()
        .unwrap()
        .insert(unrelated.txid, unrelated);
    reconcile_history(iw).await;
    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(&history.wallet_id);
        assert!(info
            .managed(&history.owner)
            .dashpay()
            .sent_payment_reconcile_swept_table
            .contains_key(&history.contact));
    }

    let late = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(700, BlockHash::all_zeros(), 0)),
        vec![(addresses[0].clone(), 40_000, OutputRole::Sent)],
    );
    let late_txid = late.txid;
    history
        .persister
        .records
        .lock()
        .unwrap()
        .insert(late_txid, late);
    assert_eq!(reconcile_history(iw).await, 1);
    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(&history.wallet_id);
        assert!(info
            .managed(&history.owner)
            .dashpay()
            .payments
            .contains_key(&late_txid.to_string()));
    }

    let reads_before = *history.persister.get_core_tx_record_calls.lock().unwrap();
    assert_eq!(reconcile_history(iw).await, 0);
    assert_eq!(
        *history.persister.get_core_tx_record_calls.lock().unwrap(),
        reads_before
    );
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_skips_repeat_sweeps_after_a_real_scan() {
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let history = History::new().await;
    let iw = history.wallet.identity();

    let _ = history.install_account().await;

    let unrelated = dashcore::Address::p2pkh(
        &dashcore::PublicKey::from_slice(&[
            0x02, 0x79, 0xBE, 0x66, 0x7E, 0xF9, 0xDC, 0xBB, 0xAC, 0x55, 0xA0, 0x62, 0x95, 0xCE,
            0x87, 0x0B, 0x07, 0x02, 0x9B, 0xFC, 0xDB, 0x2D, 0xCE, 0x28, 0xD9, 0x59, 0xF2, 0x81,
            0x5B, 0x16, 0xF8, 0x17, 0x98,
        ])
        .unwrap(),
        Network::Testnet,
    );
    let record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(11, BlockHash::all_zeros(), 0)),
        vec![(unrelated, 1_000, OutputRole::Sent)],
    );
    history
        .persister
        .records
        .lock()
        .unwrap()
        .insert(record.txid, record);

    for pass in 1..=2 {
        assert_eq!(
            reconcile_history(iw).await,
            0,
            "nothing pays this history.contact (pass {pass})"
        );
    }
    assert_eq!(
        *history
            .persister
            .list_wallet_core_txids_calls
            .lock()
            .unwrap(),
        2
    );
    assert_eq!(
        *history.persister.get_core_tx_record_calls.lock().unwrap(),
        1
    );
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_retries_failed_write_after_sibling_success() {
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let history = History::new().await;
    let iw = history.wallet.identity();

    let contact_addresses = history.install_account().await;
    let record_a = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(101, BlockHash::all_zeros(), 0)),
        vec![(contact_addresses[0].clone(), 10_000, OutputRole::Sent)],
    );
    let record_b = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(102, BlockHash::all_zeros(), 0)),
        vec![(contact_addresses[1].clone(), 20_000, OutputRole::Sent)],
    );
    let txid_a = record_a.txid;
    let txid_b = record_b.txid;
    {
        let mut recs = history.persister.records.lock().unwrap();
        recs.insert(txid_a, record_a);
        recs.insert(txid_b, record_b);
    }

    *history.persister.allow_stores_then_fail.lock().unwrap() = Some(1);
    assert_eq!(reconcile_history(iw).await, 1);

    *history.persister.allow_stores_then_fail.lock().unwrap() = None;
    assert_eq!(reconcile_history(iw).await, 1);

    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(&history.wallet_id);
        let payments = &info.managed(&history.owner).dashpay().payments;
        assert!(payments.contains_key(&txid_a.to_string()));
        assert!(payments.contains_key(&txid_b.to_string()));
    }

    let reads_after_success = *history.persister.get_core_tx_record_calls.lock().unwrap();
    assert_eq!(reconcile_history(iw).await, 0);
    assert_eq!(
        *history.persister.get_core_tx_record_calls.lock().unwrap(),
        reads_after_success
    );
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_retries_when_listed_record_is_unavailable() {
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let history = History::new().await;
    let iw = history.wallet.identity();

    let contact_addresses = history.install_account().await;
    let available = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(77, BlockHash::all_zeros(), 0)),
        vec![(contact_addresses[0].clone(), 25_000, OutputRole::Sent)],
    );
    let available_txid = available.txid;
    history
        .persister
        .records
        .lock()
        .unwrap()
        .insert(available_txid, available);
    let ghost_txid = dashcore::Txid::from([0x42; 32]);
    history
        .persister
        .listed_but_unavailable
        .lock()
        .unwrap()
        .insert(ghost_txid);

    // First sweep records what it can read but must NOT stamp the guard:
    // one listed history.wallet-funded record was unavailable.
    assert_eq!(reconcile_history(iw).await, 1);

    history
        .persister
        .listed_but_unavailable
        .lock()
        .unwrap()
        .remove(&ghost_txid);
    let late = {
        let mut record = tx_record_with_outputs(
            TransactionContext::InBlock(BlockInfo::new(78, BlockHash::all_zeros(), 0)),
            vec![(contact_addresses[1].clone(), 30_000, OutputRole::Sent)],
        );
        record.txid = ghost_txid;
        record
    };
    history
        .persister
        .records
        .lock()
        .unwrap()
        .insert(ghost_txid, late);
    assert_eq!(reconcile_history(iw).await, 1);

    let reads_after_success = *history.persister.get_core_tx_record_calls.lock().unwrap();
    assert_eq!(reconcile_history(iw).await, 0);
    assert_eq!(
        *history.persister.get_core_tx_record_calls.lock().unwrap(),
        reads_after_success
    );
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_finds_payments_past_initial_gap_window() {
    use key_wallet::managed_account::address_pool::KeySource;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let history = History::new().await;
    let iw = history.wallet.identity();

    let _ = history.install_account().await;

    let (near_address, far_address, far_index) = {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(&history.wallet_id);
        let key = account_key(history.owner, history.contact);
        let pools = info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .get(&key)
            .unwrap()
            .managed_account_type()
            .address_pools();
        let pool = (*pools.first().unwrap()).clone();
        let near_index = pool.highest_generated().unwrap();
        let far_index = near_index + pool.gap_limit();
        let mut extended = pool;
        let key_source = KeySource::Public(test_receiving_xpub(&history.owner, &history.contact));
        extended
            .generate_addresses(extended.gap_limit() + 1, &key_source)
            .unwrap();
        (
            extended.addresses()[&near_index].address.clone(),
            extended.addresses()[&far_index].address.clone(),
            far_index,
        )
    };

    let near_record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(201, BlockHash::all_zeros(), 0)),
        vec![(near_address, 10_000, OutputRole::Sent)],
    );
    let far_record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(202, BlockHash::all_zeros(), 0)),
        vec![(far_address, 20_000, OutputRole::Sent)],
    );
    let far_txid = far_record.txid;
    {
        let mut recs = history.persister.records.lock().unwrap();
        recs.insert(near_record.txid, near_record);
        recs.insert(far_txid, far_record);
    }

    assert_eq!(
        reconcile_history(iw).await,
        2,
        "the payment at derivation index {far_index} must be found by the range walk"
    );
    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&history.wallet_id);
    assert_eq!(
        info.managed(&history.owner)
            .dashpay()
            .payments
            .get(&far_txid.to_string())
            .expect("payment past the initial window")
            .amount_duffs,
        20_000
    );
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_skips_transactions_wallet_did_not_fund() {
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let history = History::new().await;
    let iw = history.wallet.identity();

    let contact_address = history.install_account().await.remove(0);
    let record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(300, BlockHash::all_zeros(), 0)),
        vec![(contact_address, 40_000, OutputRole::Sent)],
    );
    let txid = record.txid;
    history.store(record);
    history
        .persister
        .not_wallet_funded
        .lock()
        .unwrap()
        .insert(txid);

    assert_eq!(reconcile_history(iw).await, 0);
    assert_eq!(
        *history.persister.get_core_tx_record_calls.lock().unwrap(),
        0
    );
    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(&history.wallet_id);
        assert!(info.managed(&history.owner).dashpay().payments.is_empty());
    }

    assert_eq!(reconcile_history(iw).await, 0);
    assert_eq!(
        *history.persister.get_core_tx_record_calls.lock().unwrap(),
        0
    );
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_skips_backends_without_enumeration() {
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let persister = Arc::new(RecordStorePersister::default());
    *persister.enumeration_unsupported.lock().unwrap() = true;
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = identifier(0xAA);
    let contact = identifier(0xBB);

    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let p = fixtures::writer(wallet_id, &persister);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(identifier(0xAA), wallet_id, &p);
    }

    // A record exists and even pays the contact — but the backend cannot
    // enumerate, so reconstruction must not fabricate work (or entries).
    let contact_address = install_external_account(&manager, wallet_id, owner, contact)
        .await
        .remove(0);
    let record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(42, BlockHash::all_zeros(), 0)),
        vec![(contact_address, 15_000, OutputRole::Sent)],
    );
    persister
        .records
        .lock()
        .unwrap()
        .insert(record.txid, record);

    for pass in 1..=2 {
        assert_eq!(
            reconcile_history(iw).await,
            0,
            "an enumeration-less backend must reconstruct nothing (pass {pass})"
        );
    }
    assert_eq!(*persister.get_core_tx_record_calls.lock().unwrap(), 0);
    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        assert!(info.managed(&owner).dashpay().payments.is_empty());
    }
}

#[tokio::test]
async fn register_external_with_precomputed_shared_key_builds_account() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();

    let owner_id = identifier(0x11);
    let contact_id = identifier(0x22);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &fixtures::writer(wallet_id, &persister),
            )
            .unwrap();
        info.managed_mut(&owner_id)
            .apply_incoming_contact_request(fixtures::request(contact_id, owner_id, 300, 0));
        // Our own outgoing request is rotated and older. It exposes OUR
        // receiving xpub, not the contact's, so it must not pull the
        // external account's checkpoint down to wallet birth.
        info.managed_mut(&owner_id)
            .apply_sent_contact_request(ContactRequest::new(
                owner_id,
                contact_id,
                0,
                0,
                1 << ACCOUNT_REFERENCE_VERSION_SHIFT,
                vec![0; 96],
                50,
                0,
            ));
        info.core_wallet.update_synced_height(1_000);
    }

    let shared_key = [0x55u8; 32];
    let encrypted = encrypted_contact_xpub(&owner_id, &contact_id, &shared_key);

    // Bare contact identity: the `Some` path must NOT touch the contact's
    // encryption key (the signer derives the secret out-of-crate).
    let contact = bare_identity([0x22; 32]);
    let registration = iw
        .dashpay()
        .register_external_contact_account(
            &owner_id,
            &contact,
            &encrypted,
            zeroize::Zeroizing::new(shared_key),
        )
        .await
        .unwrap();
    assert_eq!(
        registration,
        crate::wallet::identity::network::contacts::ExternalAccountRegistration::Built
    );

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    assert_eq!(info.account_generation(), 0);
    assert_eq!(info.synced_height(), 1_000);
    let key = account_key(owner_id, contact_id);
    assert!(info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .contains_key(&key));
}

#[tokio::test]
async fn should_not_rewind_or_invalidate_scan_when_contact_rotation_rebuilds_external_account() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();
    let owner_id = identifier(0x11);
    let contact_id = identifier(0x22);
    let outgoing = fixtures::request(owner_id, contact_id, 100, 0);
    let incoming = fixtures::request(contact_id, owner_id, 100, 0);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &fixtures::writer(wallet_id, &persister),
            )
            .unwrap();
        info.managed_mut(&owner_id)
            .apply_established_contact(EstablishedContact::new(contact_id, outgoing, incoming));
    }
    let shared_key = [0x55u8; 32];
    let contact = bare_identity([0x22; 32]);
    iw.dashpay()
        .register_external_contact_account(
            &owner_id,
            &contact,
            &encrypted_contact_xpub(&owner_id, &contact_id, &shared_key),
            zeroize::Zeroizing::new(shared_key),
        )
        .await
        .unwrap();

    set_synced_height(&manager, wallet_id, 1_000).await;
    let generation_before = {
        let wm = iw.core.wallet_manager.read().await;
        wm.info(&wallet_id).account_generation()
    };

    // The contact rotates (version bits set, like a DIP-15 re-key), and
    // the sweep tears the stale external account down for a rebuild.
    {
        let p = fixtures::writer(wallet_id, &persister);
        let mut wm = iw.core.wallet_manager.write().await;
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
        let rekeyed = info
            .managed_mut(&owner_id)
            .apply_rotated_incoming_request(
                ContactRequest::new(
                    contact_id,
                    owner_id,
                    0,
                    0,
                    1 << ACCOUNT_REFERENCE_VERSION_SHIFT,
                    encrypted_contact_xpub(&owner_id, &contact_id, &[0x66u8; 32]),
                    900,
                    0,
                ),
                &p,
            )
            .unwrap();
        assert!(rekeyed);
        let key = account_key(owner_id, contact_id);
        wallet.accounts.dashpay_external_accounts.remove(&key);
        info.core_wallet
            .accounts
            .dashpay_external_accounts
            .remove(&key);
    }

    let rebuild_key = [0x66u8; 32];
    let registration = iw
        .dashpay()
        .register_external_contact_account(
            &owner_id,
            &contact,
            &encrypted_contact_xpub(&owner_id, &contact_id, &rebuild_key),
            zeroize::Zeroizing::new(rebuild_key),
        )
        .await
        .unwrap();
    assert_eq!(
        registration,
        crate::wallet::identity::network::contacts::ExternalAccountRegistration::Built
    );

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    assert_eq!(info.synced_height(), 1_000);
    assert_eq!(info.account_generation(), generation_before);
}

async fn wallet_with_labeled_contact(
    incoming_label: Option<Vec<u8>>,
    outgoing_label: Option<Vec<u8>>,
) -> (
    Arc<PlatformWalletManager<RecordingPersister>>,
    WalletId,
    Identifier,
    Identifier,
) {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = identifier(0x11);
    let contact = identifier(0x22);
    let p = fixtures::writer(wallet_id, &persister);

    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let mut wm = iw.core.wallet_manager.write().await;
    let info = wm.info_mut(&wallet_id);
    info.identity_manager
        .add_identity(bare_identity([0x11; 32]), 0, wallet_id, &p)
        .unwrap();
    let mut outgoing = fixtures::request(owner, contact, 200, 0);
    outgoing.encrypted_account_label = outgoing_label;
    let mut incoming = fixtures::request(contact, owner, 100, 0);
    incoming.encrypted_account_label = incoming_label;
    info.managed_mut(&owner)
        .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
    drop(wm);

    (manager, wallet_id, owner, contact)
}

async fn stored_label(
    manager: &PlatformWalletManager<RecordingPersister>,
    wallet_id: &WalletId,
    owner: &Identifier,
    contact: &Identifier,
) -> Option<String> {
    let wallet = manager.get_wallet(wallet_id).await.unwrap();
    let iw = wallet.identity();
    let wm = iw.core.wallet_manager.read().await;
    let label = wm
        .get_wallet_info(wallet_id)
        .and_then(|info| info.identity_manager.managed_identity(owner))
        .and_then(|m| m.dashpay().established_contacts().get(contact))
        .and_then(|c| c.contact_account_label.clone());
    label
}

#[tokio::test]
async fn store_contact_account_label_surfaces_incoming_label() {
    let shared = [0x55u8; 32];
    let iv = [0x11u8; 16];
    let ct = platform_encryption::encrypt_account_label(&shared, &iv, "Main wallet");
    let (manager, wallet_id, owner, contact) = wallet_with_labeled_contact(Some(ct), None).await;

    let drive = || async {
        let wallet = manager.registered_wallet(&wallet_id).await;
        wallet
            .test_dashpay()
            .store_contact_account_label(&owner, &contact, &shared)
            .await;
    };
    drive().await;
    assert_eq!(
        stored_label(&manager, &wallet_id, &owner, &contact).await,
        Some("Main wallet".to_string())
    );
    drive().await;
    assert_eq!(
        stored_label(&manager, &wallet_id, &owner, &contact).await,
        Some("Main wallet".to_string()),
    );
}

#[tokio::test]
async fn store_contact_account_label_uses_incoming_not_outgoing() {
    let shared = [0x55u8; 32];
    let iv = [0x11u8; 16];
    let theirs = platform_encryption::encrypt_account_label(&shared, &iv, "Their account");
    let ours = platform_encryption::encrypt_account_label(&shared, &iv, "My own account");
    let (manager, wallet_id, owner, contact) =
        wallet_with_labeled_contact(Some(theirs), Some(ours)).await;

    let wallet = manager.registered_wallet(&wallet_id).await;
    wallet
        .test_dashpay()
        .store_contact_account_label(&owner, &contact, &shared)
        .await;

    assert_eq!(
        stored_label(&manager, &wallet_id, &owner, &contact).await,
        Some("Their account".to_string())
    );
}

#[tokio::test]
async fn store_contact_account_label_no_label_is_none() {
    let shared = [0x55u8; 32];
    let (manager, wallet_id, owner, contact) = wallet_with_labeled_contact(None, None).await;

    let wallet = manager.registered_wallet(&wallet_id).await;
    wallet
        .test_dashpay()
        .store_contact_account_label(&owner, &contact, &shared)
        .await;

    assert_eq!(
        stored_label(&manager, &wallet_id, &owner, &contact).await,
        None,
    );
}

#[tokio::test]
async fn store_contact_account_label_undecryptable_is_none() {
    let shared = [0x55u8; 32];
    let (manager, wallet_id, owner, contact) =
        wallet_with_labeled_contact(Some(vec![0u8; 50]), None).await;

    let wallet = manager.registered_wallet(&wallet_id).await;
    wallet
        .test_dashpay()
        .store_contact_account_label(&owner, &contact, &shared)
        .await;

    assert_eq!(
        stored_label(&manager, &wallet_id, &owner, &contact).await,
        None
    );
}

#[tokio::test]
async fn store_contact_account_label_control_chars_coerced_to_none() {
    let shared = [0x55u8; 32];
    let iv = [0x11u8; 16];
    let ct = platform_encryption::encrypt_account_label(&shared, &iv, "bad\u{07}label");
    let (manager, wallet_id, owner, contact) = wallet_with_labeled_contact(Some(ct), None).await;

    let wallet = manager.registered_wallet(&wallet_id).await;
    wallet
        .test_dashpay()
        .store_contact_account_label(&owner, &contact, &shared)
        .await;

    assert_eq!(
        stored_label(&manager, &wallet_id, &owner, &contact).await,
        None
    );
}

fn orchard_address(seed: u8) -> [u8; 43] {
    use orchard::keys::{FullViewingKey, Scope, SpendingKey};

    let spending_key = SpendingKey::from_bytes([seed; 32]).unwrap();
    FullViewingKey::from(&spending_key)
        .address_at(0u32, Scope::External)
        .to_raw_address_bytes()
}

async fn wallet_with_contact_shielded_address(
    incoming: Option<Vec<u8>>,
    outgoing: Option<Vec<u8>>,
) -> (
    Arc<PlatformWalletManager<RecordingPersister>>,
    WalletId,
    Identifier,
    Identifier,
) {
    let (manager, wallet_id, owner, contact) = wallet_with_labeled_contact(None, None).await;
    {
        let wallet = manager.registered_wallet(&wallet_id).await;
        let iw = wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let established = wm
            .info_mut(&wallet_id)
            .managed_mut(&owner)
            .established_contact_mut(&contact)
            .unwrap();
        established.incoming_request.encrypted_shielded_address = incoming;
        established.outgoing_request.encrypted_shielded_address = outgoing;
    }
    (manager, wallet_id, owner, contact)
}

async fn stored_shielded_address(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: &WalletId,
    owner: &Identifier,
    contact: &Identifier,
) -> Option<[u8; 43]> {
    let wallet = manager.get_wallet(wallet_id).await.unwrap();
    let iw = wallet.identity();
    let wm = iw.core.wallet_manager.read().await;
    wm.get_wallet_info(wallet_id)
        .and_then(|info| info.identity_manager.managed_identity(owner))
        .and_then(|m| m.dashpay().established_contacts().get(contact))
        .and_then(|c| c.contact_shielded_address)
}

#[tokio::test]
async fn should_store_the_shielded_address_of_a_contacts_incoming_request() {
    let shared = [0x55u8; 32];
    let address = orchard_address(7);
    let field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &address);
    let (manager, wallet_id, owner, contact) =
        wallet_with_contact_shielded_address(Some(field.to_vec()), None).await;

    let drive = || async {
        let wallet = manager.registered_wallet(&wallet_id).await;
        wallet
            .test_dashpay()
            .store_contact_shielded_address(&owner, &contact, &[0u8; 96], &shared)
            .await;
    };
    drive().await;
    assert_eq!(
        stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
        Some(address)
    );
    drive().await;
    assert_eq!(
        stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
        Some(address)
    );
}

#[tokio::test]
async fn should_not_take_a_contacts_shielded_address_from_the_outgoing_request() {
    let shared = [0x55u8; 32];
    let ours =
        platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &orchard_address(7));
    let (manager, wallet_id, owner, contact) =
        wallet_with_contact_shielded_address(None, Some(ours.to_vec())).await;

    let wallet = manager.registered_wallet(&wallet_id).await;
    wallet
        .test_dashpay()
        .store_contact_shielded_address(&owner, &contact, &[0u8; 96], &shared)
        .await;

    assert_eq!(
        stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
        None
    );
}

#[tokio::test]
async fn should_leave_a_contact_without_a_shielded_address_it_cannot_read() {
    let shared = [0x55u8; 32];
    let (manager, wallet_id, owner, contact) =
        wallet_with_contact_shielded_address(Some(vec![0u8; 64]), None).await;

    let wallet = manager.registered_wallet(&wallet_id).await;
    wallet
        .test_dashpay()
        .store_contact_shielded_address(&owner, &contact, &[0u8; 96], &shared)
        .await;

    assert_eq!(
        stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
        None
    );
}

#[tokio::test]
async fn should_leave_the_shielded_address_alone_when_the_request_was_replaced() {
    let shared = [0x55u8; 32];
    let address = orchard_address(7);
    let field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &address);
    let (manager, wallet_id, owner, contact) =
        wallet_with_contact_shielded_address(Some(field.to_vec()), None).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let dashpay = wallet.test_dashpay();

    dashpay
        .store_contact_shielded_address(&owner, &contact, &[0x99u8; 96], &shared)
        .await;
    assert_eq!(
        stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
        None
    );

    dashpay
        .store_contact_shielded_address(&owner, &contact, &[0u8; 96], &shared)
        .await;
    dashpay
        .store_contact_shielded_address(&owner, &contact, &[0x99u8; 96], &[0x66u8; 32])
        .await;
    assert_eq!(
        stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
        Some(address)
    );
}

async fn wallet_with_contact_awaiting_its_account(
    shared_key: &[u8; 32],
    shielded_address_field: Vec<u8>,
) -> (
    Arc<PlatformWalletManager<RecordingPersister>>,
    Arc<RecordingPersister>,
    WalletId,
    Identifier,
    Identifier,
    Vec<u8>,
) {
    use crate::wallet::identity::{ContactRequest, EstablishedContact};

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = identifier(0xAA);
    let contact = identifier(0x01);
    let payload = encrypted_contact_xpub(&owner, &contact, shared_key);
    {
        let p = fixtures::writer(wallet_id, &persister);
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(owner, wallet_id, &p);
        let outgoing = fixtures::request(owner, contact, 100, 0);
        let mut incoming = ContactRequest::new(contact, owner, 0, 0, 8, payload.clone(), 100, 0);
        incoming.encrypted_shielded_address = Some(shielded_address_field);
        info.managed_mut(&owner)
            .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
    }
    (manager, persister, wallet_id, owner, contact, payload)
}

#[tokio::test]
async fn should_store_the_shielded_address_in_the_round_that_stores_the_account() {
    let shared = [0x55u8; 32];
    let address = orchard_address(7);
    let field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &address);
    let (manager, persister, wallet_id, owner, contact, payload) =
        wallet_with_contact_awaiting_its_account(&shared, field.to_vec()).await;
    let wallet = manager.registered_wallet(&wallet_id).await;

    persister.stores.lock().unwrap().clear();
    let registration = wallet
        .test_dashpay()
        .register_external_contact_account(
            &owner,
            &bare_identity(contact.to_buffer()),
            &payload,
            zeroize::Zeroizing::new(shared),
        )
        .await
        .unwrap();
    assert_eq!(registration, ExternalAccountRegistration::Built);

    {
        let stores = persister.stores.lock().unwrap();
        let round = stores
            .iter()
            .map(|(_, cs)| cs)
            .find(|cs| !cs.account_registrations.is_empty())
            .unwrap();
        let stored = round
            .contacts
            .as_ref()
            .and_then(|contacts| contacts.established.values().next())
            .unwrap();
        assert_eq!(stored.contact_shielded_address, Some(address));
    }
    assert_eq!(
        stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
        Some(address)
    );
}

#[tokio::test]
async fn should_read_the_shielded_address_again_when_the_account_round_is_retried() {
    let shared = [0x55u8; 32];
    let address = orchard_address(7);
    let field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &address);
    let (manager, persister, wallet_id, owner, contact, payload) =
        wallet_with_contact_awaiting_its_account(&shared, field.to_vec()).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let register = || async {
        wallet
            .test_dashpay()
            .register_external_contact_account(
                &owner,
                &bare_identity(contact.to_buffer()),
                &payload,
                zeroize::Zeroizing::new(shared),
            )
            .await
    };

    *persister.fail_stores.lock().unwrap() = true;
    assert!(register().await.is_err());
    assert_eq!(
        stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
        None
    );
    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.info(&wallet_id);
        assert!(!info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .contains_key(&account_key(owner, contact)));
    }

    *persister.fail_stores.lock().unwrap() = false;
    assert_eq!(
        register().await.unwrap(),
        ExternalAccountRegistration::Built
    );
    assert_eq!(
        stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
        Some(address)
    );
}

#[tokio::test]
async fn register_contact_account_with_precomputed_xpub_builds_account() {
    let (manager, _persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();

    let owner = identifier(0x11);
    let contact = identifier(0x22);

    let supplied_xpub = test_receiving_xpub(&owner, &contact);

    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, supplied_xpub)
        .await
        .unwrap();

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    let key = account_key(owner, contact);
    assert!(info
        .core_wallet
        .accounts
        .dashpay_receival_accounts
        .contains_key(&key));
}

#[tokio::test]
async fn drain_completes_register_receiving_and_clears_queue() {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};

    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();

    let owner = identifier(0x11);
    let contact = identifier(0x22);

    let seed = {
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
        mnemonic.to_seed("")
    };

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &fixtures::writer(wallet_id, &persister),
            )
            .unwrap();
        info.managed_mut(&owner)
            .dashpay_pending_contact_crypto_mut()
            .push(PendingContactCrypto {
                owner_identity_id: owner,
                contact_id: contact,
                op: PendingContactCryptoOp::RegisterReceiving,
                enqueued_at_ms: 0,
            });
    }

    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let drained = iw
        .dashpay()
        .drain_pending_contact_crypto_until(&provider, None)
        .await;
    assert_eq!(drained, 1);

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    assert!(info
        .managed(&owner)
        .dashpay()
        .pending_contact_crypto
        .is_empty());
    let key = account_key(owner, contact);
    assert!(info
        .core_wallet
        .accounts
        .dashpay_receival_accounts
        .contains_key(&key));
}

#[tokio::test]
async fn pending_contact_crypto_count_method_spans_both_identity_buckets() {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};

    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();

    let owned = identifier(0x41);
    let watched = identifier(0x42);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(
                bare_identity([0x41; 32]),
                0,
                wallet_id,
                &fixtures::writer(wallet_id, &persister),
            )
            .unwrap();
        info.managed_mut(&owned)
            .dashpay_pending_contact_crypto_mut()
            .push(PendingContactCrypto {
                owner_identity_id: owned,
                contact_id: identifier(0x01),
                op: PendingContactCryptoOp::RegisterReceiving,
                enqueued_at_ms: 0,
            });
        info.identity_manager
            .add_out_of_wallet_identity(
                bare_identity([0x42; 32]),
                &fixtures::writer(wallet_id, &persister),
            )
            .unwrap();
        info.managed_mut(&watched)
            .dashpay_pending_contact_crypto_mut()
            .push(PendingContactCrypto {
                owner_identity_id: watched,
                contact_id: identifier(0x02),
                op: PendingContactCryptoOp::AutoAccept,
                enqueued_at_ms: 0,
            });
    }

    assert_eq!(iw.dashpay().pending_contact_crypto_count().await, 2);
}

#[tokio::test]
async fn drain_processes_out_of_wallet_identity_queue() {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};

    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();

    let watched = identifier(0x42);
    let contact = identifier(0x22);
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_out_of_wallet_identity(
                bare_identity([0x42; 32]),
                &fixtures::writer(wallet_id, &persister),
            )
            .unwrap();
        info.managed_mut(&watched)
            .dashpay_pending_contact_crypto_mut()
            .push(PendingContactCrypto {
                owner_identity_id: watched,
                contact_id: contact,
                op: PendingContactCryptoOp::RegisterReceiving,
                enqueued_at_ms: 0,
            });
    }

    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let drained = iw
        .dashpay()
        .drain_pending_contact_crypto_until(&provider, None)
        .await;
    assert_eq!(drained, 1);

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    assert!(info
        .managed(&watched)
        .dashpay()
        .pending_contact_crypto
        .is_empty());
}

#[tokio::test]
async fn unaccepted_recipient_purpose_never_fetches_and_stays_recoverable() {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
    use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};

    let owner = identifier(0xAA);
    let contact = identifier(0xBB);

    let our_key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 0,
        purpose: Purpose::VOTING,
        security_level: SecurityLevel::HIGH,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: EcdsaSecretKey::from_bytes(&[0x24u8; 32])
            .unwrap()
            .public_key()
            .to_compressed()
            .to_vec()
            .into(),
        disabled_at: None,
    });
    let our_identity = fixtures::identity(owner, [(0u32, our_key)].into_iter().collect());

    let mut sdk = dash_sdk::Sdk::new_mock();
    sdk.mock()
        .expect_fetch::<Identity, Identifier>(
            contact,
            Some(identity_with_key(
                [0xBB; 32],
                0,
                KeyType::BLS12_381,
                Purpose::ENCRYPTION,
            )),
        )
        .await
        .unwrap();
    let sdk = Arc::new(sdk);

    let persister = Arc::new(RecordingPersister::default());
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        handler,
    ));
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let wallet_id = manager
        .seeded_wallet(Network::Testnet, &seed)
        .await
        .wallet_id();
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();
    let p = fixtures::writer(wallet_id, &persister);

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(our_identity, 0, wallet_id, &p)
            .unwrap();
        let outgoing = fixtures::request(owner, contact, 0, 0);
        let incoming = fixtures::request(contact, owner, 0, 0);
        let managed = info.managed_mut(&owner);
        managed.apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        managed
            .dashpay_pending_contact_crypto_mut()
            .push(PendingContactCrypto {
                owner_identity_id: owner,
                contact_id: contact,
                op: PendingContactCryptoOp::RegisterExternal {
                    encrypted_public_key: vec![7u8; 96],
                    our_decryption_key_index: 0,
                    contact_encryption_key_index: 0,
                },
                enqueued_at_ms: 0,
            });
    }

    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    for pass in 1..=2 {
        let drained = iw
            .dashpay()
            .drain_pending_contact_crypto_until(&provider, None)
            .await;
        assert_eq!(
            drained, 0,
            "pass {pass}: a purpose-rejected entry must stay queued, not be cleared"
        );
    }

    let wm = iw.core.wallet_manager.read().await;
    let managed = wm.info(&wallet_id).managed(&owner);
    assert_eq!(managed.dashpay().pending_contact_crypto.len(), 1);
    assert!(
        !managed
            .dashpay()
            .established_contacts()
            .get(&contact)
            .unwrap()
            .payment_channel_broken
    );
}

#[tokio::test]
async fn drain_decides_our_own_key_fault_without_fetching_the_contact() {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
    use dpp::identity::{KeyType, Purpose};

    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();
    let owner = identifier(0xAA);
    let contact = identifier(0xBB);
    let p = fixtures::writer(wallet_id, &persister);

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(
                identity_with_key([0xAA; 32], 0, KeyType::BLS12_381, Purpose::ENCRYPTION),
                0,
                wallet_id,
                &p,
            )
            .unwrap();
        let outgoing = fixtures::request(owner, contact, 0, 0);
        let incoming = fixtures::request(contact, owner, 0, 0);
        let managed = info.managed_mut(&owner);
        managed.apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        managed
            .dashpay_pending_contact_crypto_mut()
            .push(PendingContactCrypto {
                owner_identity_id: owner,
                contact_id: contact,
                op: PendingContactCryptoOp::RegisterExternal {
                    encrypted_public_key: vec![7u8; 96],
                    our_decryption_key_index: 0,
                    contact_encryption_key_index: 0,
                },
                enqueued_at_ms: 0,
            });
    }

    let provider = SeedCryptoProvider::from_seed(
        *Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed(""),
        Network::Testnet,
    );
    let drained = iw
        .dashpay()
        .drain_pending_contact_crypto_until(&provider, None)
        .await;

    assert_eq!(drained, 1);
    let wm = iw.core.wallet_manager.read().await;
    let managed = wm.info(&wallet_id).managed(&owner);
    assert!(
        managed
            .dashpay()
            .established_contacts()
            .get(&contact)
            .unwrap()
            .payment_channel_broken
    );
}

#[tokio::test]
async fn legacy_key_id_and_purpose_survive_the_whole_external_build() {
    use crate::wallet::identity::network::contact_requests::{
        ContactCryptoProvider, SeedCryptoProvider,
    };
    use key_wallet::bip32::KeyDerivationType;

    let (manager, _persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();
    let owner_id = identifier(0xAA);
    let contact_id = identifier(0xBB);

    const LEGACY_KEY_ID: u32 = 3;
    let path = IdentityWallet::<SpvBroadcaster>::identity_auth_derivation_path(
        Network::Testnet,
        KeyDerivationType::ECDSA,
        0,
        LEGACY_KEY_ID,
    )
    .unwrap();

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);

    let contact_secret = secp256k1::SecretKey::from_secret_bytes([0x42u8; 32]).unwrap();
    let contact_public = secp256k1::PublicKey::from_secret_key(&contact_secret);

    let ours = provider
        .ecdh_shared_secret(&path, &contact_public)
        .await
        .unwrap();

    let our_public = provider.receiving_xpub(&path).await.unwrap().public_key;
    let theirs = platform_encryption::derive_shared_key_ecdh(&contact_secret, &our_public.into());
    assert_eq!(ours.as_slice(), theirs.as_slice());

    let compact = {
        let w = key_wallet::wallet::Wallet::from_seed(
            Seed::new(*seed),
            Network::Testnet,
            WalletAccountCreationOptions::None,
        )
        .unwrap();
        crate::wallet::identity::crypto::dip14::derive_contact_xpub(
            &w,
            Network::Testnet,
            0,
            &contact_id,
            &owner_id,
        )
        .unwrap()
        .compact
        .to_bytes()
    };
    let encrypted =
        platform_encryption::encrypt_extended_public_key(&theirs, &[0x11u8; 16], &compact);

    let registration = iw
        .dashpay()
        .register_external_contact_account(&owner_id, &bare_identity([0xBB; 32]), &encrypted, ours)
        .await
        .unwrap();
    assert_eq!(
        registration,
        crate::wallet::identity::network::contacts::ExternalAccountRegistration::Built
    );
}

/// The contact replaced their request, then both keys the new one names were disabled, and an
/// earlier version marked the channel broken for it. The next launch must not pay the account of
/// the replaced request, which the store still holds, and builds the one of the new request.
#[tokio::test]
async fn should_rebuild_a_broken_channel_at_launch_once_disabled_keys_no_longer_break_it() {
    use crate::wallet::identity::network::contact_requests::{
        drop_replaced_accounts_of_broken_channels, ContactCryptoProvider,
    };
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::{KeyType, Purpose};
    use key_wallet::bip32::KeyDerivationType;

    let owner = identifier(0xAA);
    let contact = identifier(0xBB);
    let disabled = |id: [u8; 32], purpose| {
        let mut identity = identity_with_key(id, 0, KeyType::ECDSA_SECP256K1, purpose);
        for key in identity.public_keys_mut().values_mut() {
            key.set_disabled_at(12_345);
        }
        identity
    };
    let contact_secret = secp256k1::SecretKey::from_secret_bytes([0x42u8; 32]).unwrap();
    let mut contact_identity = disabled([0xBB; 32], Purpose::ENCRYPTION);
    let Some(IdentityPublicKey::V0(contact_key)) = contact_identity.public_keys_mut().get_mut(&0)
    else {
        panic!("the fixture builds version 0 keys");
    };
    contact_key.data = secp256k1::PublicKey::from_secret_key(&contact_secret)
        .serialize()
        .to_vec()
        .into();

    let mut sdk = dash_sdk::Sdk::new_mock();
    sdk.mock()
        .expect_fetch::<Identity, Identifier>(contact, Some(contact_identity))
        .await
        .unwrap();
    let persister = Arc::new(RecordingPersister::default());
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        Arc::new(sdk),
        Arc::clone(&persister),
        handler,
    ));
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let wallet_id = manager
        .seeded_wallet(Network::Testnet, &seed)
        .await
        .wallet_id();
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);

    let our_path = IdentityWallet::<SpvBroadcaster>::identity_auth_derivation_path(
        iw.core.sdk.network,
        KeyDerivationType::ECDSA,
        0,
        0,
    )
    .unwrap();
    let our_public = provider.receiving_xpub(&our_path).await.unwrap().public_key;
    let shared: [u8; 32] =
        platform_encryption::derive_shared_key_ecdh(&contact_secret, &our_public.into());
    let old_shared = [0x55u8; 32];
    // Accounts of two pairs, so that the two requests carry different keys
    let old_payload = encrypted_contact_xpub(&owner, &identifier(0xCC), &old_shared);
    let new_payload = encrypted_contact_xpub(&owner, &contact, &shared);
    let established = |reference: u32, payload: &[u8]| {
        EstablishedContact::new(
            contact,
            fixtures::request(owner, contact, 100, 0),
            ContactRequest::new(contact, owner, 0, 0, reference, payload.to_vec(), 100, 0),
        )
    };
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(
                disabled([0xAA; 32], Purpose::DECRYPTION),
                0,
                wallet_id,
                &fixtures::writer(wallet_id, &persister),
            )
            .unwrap();
        info.managed_mut(&owner)
            .apply_established_contact(established(6, &old_payload));
    }
    let registration = iw
        .dashpay()
        .register_external_contact_account(
            &owner,
            &bare_identity(contact.to_buffer()),
            &old_payload,
            zeroize::Zeroizing::new(old_shared),
        )
        .await
        .unwrap();
    assert_eq!(registration, ExternalAccountRegistration::Built);
    let key = account_key(owner, contact);
    let old_xpub = {
        let mut wm = iw.core.wallet_manager.write().await;
        let (core_wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
        let old_xpub = core_wallet.accounts.dashpay_external_accounts[&key].account_xpub;
        let mut replaced = established(7, &new_payload);
        replaced.external_account_reference = Some(6);
        replaced.payment_channel_broken = true;
        info.managed_mut(&owner).apply_established_contact(replaced);

        drop_replaced_accounts_of_broken_channels(core_wallet, info);
        assert!(!core_wallet
            .accounts
            .dashpay_external_accounts
            .contains_key(&key));
        assert!(!info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .contains_key(&key));
        DashPayView::<SpvBroadcaster>::queue_missing_contact_accounts(info);
        old_xpub
    };

    iw.dashpay()
        .drain_pending_contact_crypto_until(&provider, None)
        .await;

    let mut wm = iw.core.wallet_manager.write().await;
    let (core_wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
    let healed = &info.managed(&owner).dashpay().established_contacts()[&contact];
    assert!(!healed.payment_channel_broken);
    assert_eq!(healed.external_account_reference, Some(7));
    assert_ne!(
        core_wallet.accounts.dashpay_external_accounts[&key].account_xpub,
        old_xpub
    );
    let stores = persister.stores.lock().unwrap();
    let account_round = stores
        .iter()
        .filter_map(|(_, changeset)| changeset.contacts.as_ref())
        .flat_map(|contacts| contacts.established.values())
        .find(|contact| contact.external_account_reference == Some(7))
        .expect("the account's round stores the contact");
    assert!(!account_round.payment_channel_broken);

    // An account built from the current request stays, whatever the mark says
    info.managed_mut(&owner)
        .established_contact_mut(&contact)
        .unwrap()
        .payment_channel_broken = true;
    drop_replaced_accounts_of_broken_channels(core_wallet, info);
    assert!(core_wallet
        .accounts
        .dashpay_external_accounts
        .contains_key(&key));
}

#[tokio::test]
async fn sender_only_legacy_shape_is_not_charged_for_a_decrypt_failure() {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
    use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};

    let owner = identifier(0xAA);
    let contact = identifier(0xBB);
    let key_at = |id: u32, purpose: Purpose, byte: u8| {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: EcdsaSecretKey::from_bytes(&[byte; 32])
                .unwrap()
                .public_key()
                .to_compressed()
                .to_vec()
                .into(),
            disabled_at: None,
        })
    };

    let our_identity = fixtures::identity(
        owner,
        [(0u32, key_at(0, Purpose::DECRYPTION, 0x24))]
            .into_iter()
            .collect(),
    );
    let contact_identity = fixtures::identity(
        contact,
        [(0u32, key_at(0, Purpose::AUTHENTICATION, 0x42))]
            .into_iter()
            .collect(),
    );

    let mut sdk = dash_sdk::Sdk::new_mock();
    sdk.mock()
        .expect_fetch::<Identity, Identifier>(contact, Some(contact_identity))
        .await
        .unwrap();
    let sdk = Arc::new(sdk);

    let persister = Arc::new(RecordingPersister::default());
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        handler,
    ));
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let wallet_id = manager
        .seeded_wallet(Network::Testnet, &seed)
        .await
        .wallet_id();
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();
    let p = fixtures::writer(wallet_id, &persister);

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(our_identity, 0, wallet_id, &p)
            .unwrap();
        let outgoing = fixtures::request(owner, contact, 0, 0);
        let incoming = fixtures::request(contact, owner, 0, 0);
        let managed = info.managed_mut(&owner);
        managed.apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        managed
            .dashpay_pending_contact_crypto_mut()
            .push(PendingContactCrypto {
                owner_identity_id: owner,
                contact_id: contact,
                op: PendingContactCryptoOp::RegisterExternal {
                    encrypted_public_key: vec![7u8; 96],
                    our_decryption_key_index: 0,
                    contact_encryption_key_index: 0,
                },
                enqueued_at_ms: 0,
            });
    }

    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let drained = iw
        .dashpay()
        .drain_pending_contact_crypto_until(&provider, None)
        .await;
    assert_eq!(drained, 0);

    let wm = iw.core.wallet_manager.read().await;
    let managed = wm.info(&wallet_id).managed(&owner);
    assert!(
        !managed
            .dashpay()
            .established_contacts()
            .get(&contact)
            .unwrap()
            .payment_channel_broken
    );
}

#[tokio::test]
async fn drain_leaves_register_external_it_cannot_complete() {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
    use crate::wallet::identity::network::contact_requests::ContactCryptoProvider;

    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();
    let owner = identifier(0x11);
    let contact = identifier(0x22);

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_out_of_wallet_identity(
                bare_identity([0x11; 32]),
                &fixtures::writer(wallet_id, &persister),
            )
            .unwrap();
        info.managed_mut(&owner)
            .dashpay_pending_contact_crypto_mut()
            .push(PendingContactCrypto {
                owner_identity_id: owner,
                contact_id: contact,
                op: PendingContactCryptoOp::RegisterExternal {
                    encrypted_public_key: vec![7u8; 96],
                    our_decryption_key_index: 0,
                    contact_encryption_key_index: 0,
                },
                enqueued_at_ms: 0,
            });
    }

    struct UnusedProvider;
    #[async_trait::async_trait]
    impl ContactCryptoProvider for UnusedProvider {
        async fn receiving_xpub(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
        ) -> WalletResult<key_wallet::bip32::ExtendedPubKey> {
            Err(PlatformWalletError::InvalidIdentityData(
                "unused in this test".to_string(),
            ))
        }
        async fn ecdh_shared_secret(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
            _peer: &secp256k1::PublicKey,
        ) -> WalletResult<zeroize::Zeroizing<[u8; 32]>> {
            Ok(zeroize::Zeroizing::new([0u8; 32]))
        }
        async fn export_auto_accept_private_key(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
        ) -> WalletResult<EcdsaSecretKey> {
            unimplemented!("auto-accept QR is a send-path method, not exercised by the drain")
        }
        async fn export_invitation_private_key(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
        ) -> WalletResult<EcdsaSecretKey> {
            unimplemented!("invitation create is a send-path method, not exercised by the drain")
        }
        async fn account_reference(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
            _compact_xpub: &[u8],
            _account_index: u32,
            _version: u32,
        ) -> WalletResult<u32> {
            unimplemented!("accountReference is a send-path method, not exercised by the drain")
        }
        async fn unmask_account_reference(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
            _compact_xpub: &[u8],
            _account_reference: u32,
        ) -> WalletResult<(u32, u32)> {
            unimplemented!("accountReference is a send-path method, not exercised by the drain")
        }
        async fn contact_info_seal(
            &self,
            _root_path: &key_wallet::bip32::DerivationPath,
            _derivation_index: u32,
            _contact_id: &[u8; 32],
            _private_data_plaintext: &[u8],
            _private_data_iv: &[u8; 16],
        ) -> WalletResult<crate::wallet::identity::network::ContactInfoSealed> {
            unimplemented!("contactInfo is not exercised by this drain test")
        }
        async fn contact_info_open(
            &self,
            _root_path: &key_wallet::bip32::DerivationPath,
            _derivation_index: u32,
            _enc_to_user_id: &[u8; 32],
            _private_data_blob: &[u8],
        ) -> WalletResult<crate::wallet::identity::network::ContactInfoOpened> {
            unimplemented!("contactInfo is not exercised by this drain test")
        }
    }

    let drained = iw
        .dashpay()
        .drain_pending_contact_crypto_until(&UnusedProvider, None)
        .await;
    assert_eq!(drained, 0);
    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    assert_eq!(
        info.managed(&owner).dashpay().pending_contact_crypto.len(),
        1
    );
}

#[tokio::test]
async fn contact_info_decrypt_drain_rejects_non_owned_identity() {
    let (manager, _persister, wallet_id) = make_wallet().await;
    let iw = manager.registered_wallet(&wallet_id).await;
    let iw = iw.identity();
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let not_ours = identifier(0x99);
    let err = iw
        .dashpay()
        .drain_contact_info_decrypt(&not_ours, &provider)
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::InvalidIdentityData(_));
}

#[tokio::test]
async fn seedless_sweep_enqueues_contact_info_decrypt() {
    use crate::changeset::PendingContactCryptoKind;
    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let owner = identifier(0x11);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &fixtures::writer(wallet_id, &persister),
            )
            .unwrap();
    }
    let applied = iw.dashpay().sync_contact_infos().await.unwrap();
    assert_eq!(applied, 0);
    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    assert!(info
        .managed(&owner)
        .dashpay()
        .pending_contact_crypto
        .iter()
        .any(|e| e.op.kind() == PendingContactCryptoKind::ContactInfoDecrypt));
}

// -----------------------------------------------------------------------
// send_payment drains the deferred contact-crypto queue first
// -----------------------------------------------------------------------
//
// The original sender's external-account build is enqueued by the
// signerless sweep and completed by the contact-crypto drain. The
// drain runs at the start of `send_payment` (with the signer-backed
// provider) so the external account is built before the send resolves it —
// otherwise the first `send_payment` after establishing a contact fails the
// external-account lookup even though the build is queued and ready.
//
// Coverage is split across two tests because the mock SDK's
// `expect_fetch::<Identity>` is single-shot and the `RegisterExternal`
// drain branch fetches the contact identity through it — a second fetch in
// a run returns a stale identity whose key yields a different ECDH secret,
// so the in-process drain of a `RegisterExternal` op cannot be made to
// build the external account deterministically under the mock.
//   * `send_payment_runs_pending_contact_crypto_drain` pins the mechanism:
//     `send_payment` runs the drain before the external lookup (verified
//     with a `RegisterReceiving` op, which the faithful `SeedCryptoProvider`
//     completes with no fetch).
//   * `send_payment_passes_external_lookup_once_account_built` pins the
//     complementary half: once the external account exists, the lookup
//     passes and the send proceeds past it.
// The full drain-then-send of a queued `RegisterExternal` is exercised
// end-to-end by the live DashPay e2e flow.

/// A payment address for a contact the wallet holds no payment account for is refused before
/// anything is reserved or sent, as not sent, and the message names no internal step.
#[tokio::test]
async fn reserve_payment_address_for_a_contact_without_an_account_is_not_sent() {
    let (manager, _persister, wallet_id, owner, _contact) =
        register_sender_and_external_account().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);

    let error = wallet
        .identity()
        .dashpay()
        .reserve_payment_address(&owner, &identifier(0x99), &provider)
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert!(
        error
            .to_string()
            .contains("the contact is not established in this wallet")
            && !error
                .to_string()
                .contains("register_external_contact_account"),
        "{error}"
    );
}

#[tokio::test]
async fn reserve_payment_address_needs_no_core_funds_and_rotates_with_core_send() {
    let (manager, persister, wallet_id, owner, contact) =
        register_sender_and_external_account().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    persister.stores.lock().unwrap().clear();
    let first = iw
        .dashpay()
        .reserve_payment_address(&owner, &contact, &provider)
        .await
        .unwrap();
    let second = iw
        .dashpay()
        .reserve_payment_address(&owner, &contact, &provider)
        .await
        .unwrap();
    assert_ne!(first, second);
    {
        let stores = persister.stores.lock().unwrap();
        for address in [&first, &second] {
            assert!(stores
                .iter()
                .flat_map(|(_, cs)| &cs.account_address_pools)
                .flat_map(|pool| &pool.addresses)
                .any(|info| &info.address == address && info.is_used()));
        }
    }
    fund_bip44_account_0(&manager, wallet_id, 0xC5, 120_000).await;
    let signer = seed_signer(*seed);
    with_accepting_broadcaster(iw)
        .dashpay()
        .send_payment(&owner, &contact, 50_000, None, &signer, &provider)
        .await
        .unwrap();
    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    let key = account_key(owner, contact);
    let pools = info.core_wallet.accounts.dashpay_external_accounts[&key]
        .managed_account_type()
        .address_pools();
    assert_eq!(
        pools[0]
            .addresses()
            .values()
            .filter(|info| info.is_used())
            .count(),
        3
    );
}

#[tokio::test]
async fn reserve_payment_address_survives_concurrent_core_rejection() {
    let (manager, persister, wallet_id, owner, contact) =
        register_sender_and_external_account().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xC6, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let entered = Arc::new(tokio::sync::Barrier::new(2));
    let release = Arc::new(tokio::sync::Barrier::new(2));
    let gated = with_gated_rejecting_broadcaster(iw, Arc::clone(&entered), Arc::clone(&release));
    let send = async {
        gated
            .dashpay()
            .send_payment(&owner, &contact, 50_000, None, &signer, &provider)
            .await
    };
    let reserve = async {
        entered.wait().await;
        let address = iw
            .dashpay()
            .reserve_payment_address(&owner, &contact, &provider)
            .await
            .unwrap();
        release.wait().await;
        address
    };
    let (send_result, reserved) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(send, reserve)
    })
    .await
    .unwrap();
    assert_matches!(
        send_result,
        Err(PlatformWalletError::TransactionBroadcast(_))
    );
    let stores = persister.stores.lock().unwrap();
    let latest = stores
        .iter()
        .rev()
        .flat_map(|(_, cs)| &cs.account_address_pools)
        .find(|pool| {
            matches!(
                pool.account_type,
                key_wallet::account::AccountType::DashpayExternalAccount { .. }
            )
        })
        .unwrap();
    assert!(latest
        .addresses
        .iter()
        .any(|info| info.address == reserved && info.is_used()));
}

#[tokio::test]
async fn reserve_payment_address_does_not_expose_on_persistence_failure() {
    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = identifier(0xAA);
    let contact = identifier(0xBB);
    let addresses = install_external_account(&manager, wallet_id, owner, contact).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    *persister.allow_stores_then_fail.lock().unwrap() = Some(0);
    assert_matches!(
        wallet
            .test_dashpay()
            .reserve_payment_address(&owner, &contact, &provider)
            .await,
        Err(PlatformWalletError::PersisterStore(_))
    );
    *persister.allow_stores_then_fail.lock().unwrap() = None;
    let next = wallet
        .test_dashpay()
        .reserve_payment_address(&owner, &contact, &provider)
        .await
        .unwrap();
    assert_ne!(next, addresses[0]);
    assert!(wallet
        .test_dashpay()
        .reserve_payment_address(&contact, &owner, &provider)
        .await
        .is_err());
}

/// Persister that parks the FIRST external-pool store inside `store`, after the caller has captured
/// its whole-pool snapshot, until the test releases it. Every store is recorded in arrival order so
/// the test can assert which snapshot reached the host last. Both waits are bounded so a regression
/// fails the test instead of wedging the runtime on a worker thread parked inside a sync store.
struct PausingPoolPersister {
    stores: Mutex<Vec<PlatformWalletChangeSet>>,
    parked_once: std::sync::atomic::AtomicBool,
    entered: (Mutex<bool>, std::sync::Condvar),
    release: (Mutex<bool>, std::sync::Condvar),
}

impl PausingPoolPersister {
    const WAIT: Duration = Duration::from_secs(5);

    fn new() -> Self {
        Self {
            stores: Mutex::new(Vec::new()),
            parked_once: std::sync::atomic::AtomicBool::new(false),
            entered: (Mutex::new(false), std::sync::Condvar::new()),
            release: (Mutex::new(false), std::sync::Condvar::new()),
        }
    }

    fn signal(flag: &(Mutex<bool>, std::sync::Condvar)) {
        *flag.0.lock().unwrap() = true;
        flag.1.notify_all();
    }

    fn wait_for(flag: &(Mutex<bool>, std::sync::Condvar)) -> bool {
        let guard = flag.0.lock().unwrap();
        let (guard, _) = flag
            .1
            .wait_timeout_while(guard, Self::WAIT, |raised| !*raised)
            .unwrap();
        *guard
    }

    fn external_pool_snapshots(&self) -> Vec<Vec<key_wallet::AddressInfo>> {
        self.stores
            .lock()
            .unwrap()
            .iter()
            .flat_map(|cs| &cs.account_address_pools)
            .filter(|pool| {
                matches!(
                    pool.account_type,
                    key_wallet::account::AccountType::DashpayExternalAccount { .. }
                )
            })
            .map(|pool| pool.addresses.clone())
            .collect()
    }
}

impl PlatformWalletPersistence for PausingPoolPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        let is_external_pool = changeset.account_address_pools.iter().any(|pool| {
            matches!(
                pool.account_type,
                key_wallet::account::AccountType::DashpayExternalAccount { .. }
            )
        });
        if is_external_pool
            && !self
                .parked_once
                .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            Self::signal(&self.entered);
            Self::wait_for(&self.release);
        }
        self.stores.lock().unwrap().push(changeset);
        Ok(())
    }
    noop_persistence!(load);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reserve_payment_address_cannot_persist_ahead_of_a_paused_reservation() {
    let persister = Arc::new(PausingPoolPersister::new());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = identifier(0xAC);
    let contact = identifier(0xBD);
    install_external_account(&manager, wallet_id, owner, contact).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let reserve = |wallet: Arc<PlatformWallet>| {
        let seed = seed.clone();
        tokio::spawn(async move {
            let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
            wallet
                .test_dashpay()
                .reserve_payment_address(&owner, &contact, &provider)
                .await
        })
    };

    let first = reserve(Arc::clone(&wallet));
    let entered = Arc::clone(&persister);
    assert!(
        tokio::task::spawn_blocking(move || PausingPoolPersister::wait_for(&entered.entered))
            .await
            .unwrap()
    );

    let mut second = reserve(Arc::clone(&wallet));
    let raced = tokio::time::timeout(Duration::from_millis(500), &mut second).await;
    let leaked = persister.external_pool_snapshots();
    PausingPoolPersister::signal(&persister.release);
    assert!(
        raced.is_err(),
        "a competing reservation completed while the first one's store was still \
         parked, so its snapshot can be overwritten by the stale one: {raced:?}"
    );
    assert!(leaked.is_empty());

    let first = first.await.unwrap().unwrap();
    let second = second.await.unwrap().unwrap();
    assert_ne!(first, second);

    let snapshots = persister.external_pool_snapshots();
    assert_eq!(snapshots.len(), 2);
    let used = |snapshot: &[key_wallet::AddressInfo]| {
        snapshot
            .iter()
            .filter(|info| info.is_used())
            .map(|info| info.address.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(used(&snapshots[0]), vec![first.clone()]);
    let latest = used(&snapshots[1]);
    assert!(
        latest.contains(&first) && latest.contains(&second),
        "the last persisted snapshot must carry both reservations, got {latest:?}"
    );
}

#[tokio::test]
async fn reserve_payment_address_runs_verified_contact_crypto_drain() {
    assert_payment_runs_pending_contact_crypto_drain(true).await;
}

#[tokio::test]
async fn send_payment_runs_pending_contact_crypto_drain() {
    assert_payment_runs_pending_contact_crypto_drain(false).await;
}

async fn assert_payment_runs_pending_contact_crypto_drain(reserve_only: bool) {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};

    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();

    let owner = identifier(0x11);
    let queued_contact = identifier(0x33);
    let pay_contact = identifier(0x22);

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &fixtures::writer(wallet_id, &persister),
            )
            .unwrap();
        info.managed_mut(&owner)
            .dashpay_pending_contact_crypto_mut()
            .push(PendingContactCrypto {
                owner_identity_id: owner,
                contact_id: queued_contact,
                op: PendingContactCryptoOp::RegisterReceiving,
                enqueued_at_ms: 0,
            });
    }

    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let signer = seed_signer(*seed);

    let result = if reserve_only {
        let foreign = SeedCryptoProvider::from_seed([42; 64], Network::Testnet);
        assert_matches!(
            iw.dashpay()
                .reserve_payment_address(&owner, &pay_contact, &foreign)
                .await,
            Err(PlatformWalletError::SeedMismatch { .. })
        );
        iw.dashpay()
            .reserve_payment_address(&owner, &pay_contact, &provider)
            .await
            .map(|_| ())
    } else {
        iw.dashpay()
            .send_payment(&owner, &pay_contact, 10_000, None, &signer, &provider)
            .await
            .map(|_| ())
    };
    assert!(result.is_err());

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    let receiving_key = account_key(owner, queued_contact);
    assert!(info
        .core_wallet
        .accounts
        .dashpay_receival_accounts
        .contains_key(&receiving_key));
    assert!(!info
        .managed(&owner)
        .dashpay()
        .pending_contact_crypto
        .iter()
        .any(|e| e.contact_id == queued_contact));
}

#[tokio::test]
async fn send_payment_passes_external_lookup_once_account_built() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();

    let owner_id = identifier(0x11);
    let contact_id = identifier(0x22);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &fixtures::writer(wallet_id, &persister),
            )
            .unwrap();
    }

    let shared_key = [0x55u8; 32];
    let encrypted = encrypted_contact_xpub(&owner_id, &contact_id, &shared_key);
    let contact = bare_identity([0x22; 32]);
    iw.dashpay()
        .register_external_contact_account(
            &owner_id,
            &contact,
            &encrypted,
            zeroize::Zeroizing::new(shared_key),
        )
        .await
        .unwrap();

    let (signer, provider) = test_signer_and_provider();

    let err = iw
        .dashpay()
        .send_payment(&owner_id, &contact_id, 10_000, None, &signer, &provider)
        .await
        .unwrap_err();

    if let PlatformWalletError::InvalidIdentityData(msg) = err.dispatched_source() {
        assert!(
            !msg.contains("holds no DashPay payment account"),
            "send_payment must get PAST the external-account lookup once \
             the account is built, got: {msg}"
        );
    }
}

#[tokio::test]
async fn contact_payment_funds_from_a_dashpay_receiving_account() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();

    let owner_id = identifier(0x11);
    let contact_id = identifier(0x22);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &fixtures::writer(wallet_id, &persister),
            )
            .unwrap();
    }

    iw.dashpay()
        .register_contact_account(
            &owner_id,
            &contact_id,
            0,
            test_receiving_xpub(&owner_id, &contact_id),
        )
        .await
        .unwrap();
    plant_receival_utxo(&manager, wallet_id, owner_id, contact_id, 0x21, 1_000_000).await;

    let shared_key = [0x55u8; 32];
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let compact = {
        let w = key_wallet::wallet::Wallet::from_seed(
            Seed::new(*seed),
            Network::Testnet,
            WalletAccountCreationOptions::None,
        )
        .unwrap();
        crate::wallet::identity::crypto::dip14::derive_contact_xpub(
            &w,
            Network::Testnet,
            0,
            &owner_id,
            &contact_id,
        )
        .unwrap()
        .compact
        .to_bytes()
    };
    let encrypted =
        platform_encryption::encrypt_extended_public_key(&shared_key, &[0x11u8; 16], &compact);
    iw.dashpay()
        .register_external_contact_account(
            &owner_id,
            &bare_identity([0x22; 32]),
            &encrypted,
            zeroize::Zeroizing::new(shared_key),
        )
        .await
        .unwrap();

    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let signer = seed_signer(*seed);
    let result = iw
        .dashpay()
        .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
        .await;

    if let Err(e) = &result {
        let msg = e.to_string();
        assert!(
            !msg.contains("Insufficient funds") && !msg.contains("No UTXOs available"),
            "the contact-receiving account's 1_000_000 duffs must be offered to \
             selection — BIP44-only funding is the bug this pins, got: {msg}"
        );
    }
}

#[tokio::test]
async fn send_payment_failed_build_returns_the_address_to_the_pool() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();

    let owner_id = identifier(0x11);
    let contact_id = identifier(0x22);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &fixtures::writer(wallet_id, &persister),
            )
            .unwrap();
    }

    let shared_key = [0x55u8; 32];
    let encrypted = encrypted_contact_xpub(&owner_id, &contact_id, &shared_key);
    let contact = bare_identity([0x22; 32]);
    iw.dashpay()
        .register_external_contact_account(
            &owner_id,
            &contact,
            &encrypted,
            zeroize::Zeroizing::new(shared_key),
        )
        .await
        .unwrap();

    let (signer, provider) = test_signer_and_provider();

    for attempt in 1..=2 {
        iw.dashpay()
            .send_payment(&owner_id, &contact_id, 10_000, None, &signer, &provider)
            .await
            .unwrap_err();
        let _ = attempt;
    }

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    let key = account_key(owner_id, contact_id);
    let account = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get(&key)
        .unwrap();
    let pools = account.managed_account_type().address_pools();
    let pool = pools.first().unwrap();
    assert_eq!(pool.highest_used(), None);
    assert_eq!(pool.highest_used(), None);
}

#[tokio::test]
async fn rejected_broadcast_releases_every_pooled_funding_account() {
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();

    fund_bip44_account_0(&manager, wallet_id, 0xC1, 60_000).await;
    iw.dashpay()
        .register_contact_account(
            &owner_id,
            &contact_id,
            0,
            test_receiving_xpub(&owner_id, &contact_id),
        )
        .await
        .unwrap();
    plant_receival_utxo(&manager, wallet_id, owner_id, contact_id, 0xC2, 60_000).await;

    let (signer, provider) = test_signer_and_provider();

    let rejecting = with_rejecting_broadcaster(iw);
    let err = rejecting
        .dashpay()
        .send_payment(&owner_id, &contact_id, 80_000, None, &signer, &provider)
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::TransactionBroadcast(_));

    let accepting = with_accepting_broadcaster(iw);
    accepting
        .dashpay()
        .send_payment(&owner_id, &contact_id, 80_000, None, &signer, &provider)
        .await
        .unwrap();
}

#[tokio::test]
async fn send_payment_rejected_broadcast_returns_the_address_to_the_pool() {
    let sender = FundedSender::new(0xB7).await;
    let iw = sender.wallet.identity();

    sender.persister.stores.lock().unwrap().clear();

    let iw_send = with_rejecting_broadcaster(iw);
    let err = iw_send
        .dashpay()
        .send_payment(
            &sender.owner_id,
            &sender.contact_id,
            50_000,
            None,
            &sender.signer,
            &sender.provider,
        )
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::TransactionBroadcast(_));

    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(&sender.wallet_id);
        let key = account_key(sender.owner_id, sender.contact_id);
        let account = info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .get(&key)
            .unwrap();
        let pools = account.managed_account_type().address_pools();
        let pool = pools.first().unwrap();
        assert_eq!(pool.highest_used(), None);
    }

    let stores = sender.persister.stores.lock().unwrap();
    let last_external_pool_snapshot = stores
        .iter()
        .rev()
        .flat_map(|(_, changeset)| changeset.account_address_pools.iter())
        .find(|entry| {
            matches!(
                entry.account_type,
                AccountType::DashpayExternalAccount { .. }
            )
        })
        .unwrap();
    assert!(last_external_pool_snapshot
        .addresses
        .iter()
        .all(|address_info| !address_info.is_used()));
    assert!(
        stores
            .iter()
            .flat_map(|(_, changeset)| changeset.account_address_pools.iter())
            .filter(|entry| matches!(
                entry.account_type,
                AccountType::DashpayExternalAccount { .. }
            ))
            .count()
            >= 2
    );
}

#[tokio::test]
async fn send_payment_persists_external_pool_used_flip_after_releasing_lock() {
    type ManagerLock = tokio::sync::RwLock<WalletManager<PlatformWalletInfo>>;
    struct LockProbePersister {
        manager: Mutex<Option<std::sync::Weak<ManagerLock>>>,
        external_pool_store_unlocked: Mutex<Option<bool>>,
    }

    impl PlatformWalletPersistence for LockProbePersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            let carries_external_pool = changeset
                .account_address_pools
                .iter()
                .any(|e| matches!(e.account_type, AccountType::DashpayExternalAccount { .. }));
            if carries_external_pool {
                let unlocked = self
                    .manager
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(|w| w.upgrade())
                    .map(|m| m.try_read().is_ok())
                    .unwrap_or(false);
                let mut seen = self.external_pool_store_unlocked.lock().unwrap();
                *seen = Some(seen.unwrap_or(true) && unlocked);
            }
            Ok(())
        }
        noop_persistence!(load);
    }

    let probe = Arc::new(LockProbePersister {
        manager: Mutex::new(None),
        external_pool_store_unlocked: Mutex::new(None),
    });
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&probe)).await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();
    *probe.manager.lock().unwrap() = Some(Arc::downgrade(&iw.core.wallet_manager));

    let owner_id = identifier(0x11);
    let contact_id = identifier(0x22);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &fixtures::writer(wallet_id, &probe),
            )
            .unwrap();
    }

    let shared_key = [0x55u8; 32];
    let encrypted = encrypted_contact_xpub(&owner_id, &contact_id, &shared_key);
    let contact = bare_identity([0x22; 32]);
    iw.dashpay()
        .register_external_contact_account(
            &owner_id,
            &contact,
            &encrypted,
            zeroize::Zeroizing::new(shared_key),
        )
        .await
        .unwrap();

    *probe.external_pool_store_unlocked.lock().unwrap() = None;

    fund_bip44_account_0(&manager, wallet_id, 0xA1, 100_000).await;

    let (signer, provider) = test_signer_and_provider();

    let iw_send = with_accepting_broadcaster(iw);
    iw_send
        .dashpay()
        .send_payment(&owner_id, &contact_id, 50_000, None, &signer, &provider)
        .await
        .unwrap();

    let observed = *probe.external_pool_store_unlocked.lock().unwrap();
    assert_eq!(observed, Some(true));
}

/// Broadcaster stub that accepts every transaction, so a send-path test can reach `send_payment`'s
/// return value. The production `identity()` pins [`SpvBroadcaster`], whose runtime is never
/// started in tests (`broadcast` returns `Rejected { "SPV client not started" }`); the
/// `IdentityWallet<B>` broadcaster generic is the sanctioned injection seam, exercised here with
/// the same-crate `pub(crate)` fields. The build + sign + fee computation all run for real — only
/// the network transport is stubbed.
struct AcceptingBroadcaster;

#[async_trait::async_trait]
impl TransactionBroadcaster for AcceptingBroadcaster {
    async fn broadcast(
        &self,
        transaction: &dashcore::Transaction,
    ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
        Ok(transaction.txid())
    }
}

#[tokio::test]
async fn a_suspended_contact_payment_fences_its_inputs_against_a_competing_build() {
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();

    fund_bip44_account_0(&manager, wallet_id, 0xD1, 1_000_000).await;
    let funded = dashcore::OutPoint {
        txid: dashcore::Txid::from_slice(&[0xD1; 32]).unwrap(),
        vout: 0,
    };

    let (signer, provider) = test_signer_and_provider();

    let stamped = synced_height(&manager, wallet_id).await;
    let entered = Arc::new(tokio::sync::Barrier::new(2));
    let release = Arc::new(tokio::sync::Barrier::new(2));
    let gated = with_gated_broadcaster(iw, Arc::clone(&entered), Arc::clone(&release));
    let accepting = with_accepting_broadcaster(iw);

    let parked = async {
        gated
            .dashpay()
            .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
            .await
    };

    let competitor = async {
        entered.wait().await;

        set_synced_height(&manager, wallet_id, stamped + 17_000).await;

        let racing = accepting
            .dashpay()
            .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
            .await;
        release.wait().await;
        racing
    };

    let (sent, racing) = tokio::join!(parked, competitor);

    match racing {
        Err(PlatformWalletError::InputMidBroadcast { outpoint }) => assert_eq!(outpoint, funded),
        other => panic!(
            "a competing build must be refused while the original is mid-broadcast — \
             unfenced, it returned a second signed transaction spending the same \
             input, got {other:?}"
        ),
    }

    assert!(
        sent.is_ok(),
        "the parked payment itself must complete normally, got {sent:?}"
    );
}

#[tokio::test]
async fn the_contact_send_fence_outlives_its_rejected_broadcast_reservation_cleanup() {
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();

    fund_bip44_account_0(&manager, wallet_id, 0xD2, 1_000_000).await;
    let funded = dashcore::OutPoint {
        txid: dashcore::Txid::from_slice(&[0xD2; 32]).unwrap(),
        vout: 0,
    };

    let (signer, provider) = test_signer_and_provider();

    let entered = Arc::new(tokio::sync::Barrier::new(2));
    let release = Arc::new(tokio::sync::Barrier::new(2));
    let gated = with_gated_rejecting_broadcaster(iw, Arc::clone(&entered), Arc::clone(&release));

    let parked = async {
        gated
            .dashpay()
            .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
            .await
    };

    let observer = async {
        entered.wait().await;

        let held = iw.core.wallet_manager.write().await;

        release.wait().await;
        for _ in 0..256 {
            tokio::task::yield_now().await;
        }

        let observed = wallet_arc.generation().in_broadcast_fence_state(&funded);
        drop(held);
        observed
    };

    let (sent, observed) = tokio::join!(parked, observer);

    assert!(
        observed.is_some(),
        "the contact-send fence must still stand while the rejected \
         broadcast's reservation cleanup is pending — it was already \
         released (observed: {observed:?})"
    );

    assert!(
        sent.is_err(),
        "a definitively rejected send must surface an error, got {sent:?}"
    );

    assert_eq!(
        wallet_arc.generation().in_broadcast_fence_state(&funded),
        None
    );
}

#[tokio::test]
async fn cancelling_the_rejected_broadcast_cleanup_leaves_no_fence() {
    use std::task::{Context, Poll, Waker};

    fn poll_now<F: std::future::Future>(mut future: std::pin::Pin<&mut F>) -> Poll<F::Output> {
        future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
    }

    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();

    fund_bip44_account_0(&manager, wallet_id, 0xD3, 1_000_000).await;
    let funded = dashcore::OutPoint {
        txid: dashcore::Txid::from_slice(&[0xD3; 32]).unwrap(),
        vout: 0,
    };

    let (signer, provider) = test_signer_and_provider();

    let entered = Arc::new(tokio::sync::Barrier::new(2));
    let release = Arc::new(tokio::sync::Barrier::new(2));
    let gated = with_gated_rejecting_broadcaster(iw, Arc::clone(&entered), Arc::clone(&release));

    let dashpay = gated.dashpay();
    let mut send =
        Box::pin(dashpay.send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider));

    assert!(poll_now(send.as_mut()).is_pending());
    entered.wait().await;

    let held = iw.core.wallet_manager.write().await;

    assert!(poll_now(send.as_mut()).is_pending());
    release.wait().await;
    assert!(poll_now(send.as_mut()).is_pending());

    assert_eq!(
        wallet_arc.generation().in_broadcast_fence_state(&funded),
        Some((1, false, false))
    );

    drop(send);
    drop(held);

    // The rejection was established before the cleanup began, so the
    // cancelled cleanup must not settle the fence as a pending spend —
    // nothing was sent, so nothing could ever be observed spent to clear
    // it. The outpoint must be left unfenced.
    assert_eq!(
        wallet_arc.generation().in_broadcast_fence_state(&funded),
        None
    );
}

/// [`GatedBroadcaster`], but the transport definitively REJECTS after the
/// park — the shape the rejection-arm ordering test needs.
struct GatedRejectingBroadcaster {
    entered: Arc<tokio::sync::Barrier>,
    release: Arc<tokio::sync::Barrier>,
}

#[async_trait::async_trait]
impl TransactionBroadcaster for GatedRejectingBroadcaster {
    async fn broadcast(
        &self,
        _transaction: &dashcore::Transaction,
    ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
        self.entered.wait().await;
        self.release.wait().await;
        Err(crate::broadcaster::BroadcastError::Rejected {
            reason: "test rejection".to_string(),
        })
    }
}

fn with_gated_rejecting_broadcaster(
    real: &IdentityWallet<SpvBroadcaster>,
    entered: Arc<tokio::sync::Barrier>,
    release: Arc<tokio::sync::Barrier>,
) -> IdentityWallet<GatedRejectingBroadcaster> {
    with_identity_broadcaster(real, GatedRejectingBroadcaster { entered, release })
}

/// Broadcaster stub that PARKS inside `broadcast` — the production suspension the in-broadcast
/// fence exists to cover. It signals `entered` once it has the transaction (guard already dropped,
/// nothing submitted) and waits on `release` before returning.
struct GatedBroadcaster {
    entered: Arc<tokio::sync::Barrier>,
    release: Arc<tokio::sync::Barrier>,
}

#[async_trait::async_trait]
impl TransactionBroadcaster for GatedBroadcaster {
    async fn broadcast(
        &self,
        transaction: &dashcore::Transaction,
    ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
        self.entered.wait().await;
        self.release.wait().await;
        Ok(transaction.txid())
    }
}

fn with_gated_broadcaster(
    real: &IdentityWallet<SpvBroadcaster>,
    entered: Arc<tokio::sync::Barrier>,
    release: Arc<tokio::sync::Barrier>,
) -> IdentityWallet<GatedBroadcaster> {
    with_identity_broadcaster(real, GatedBroadcaster { entered, release })
}

fn with_accepting_broadcaster(
    real: &IdentityWallet<SpvBroadcaster>,
) -> IdentityWallet<AcceptingBroadcaster> {
    with_identity_broadcaster(real, AcceptingBroadcaster)
}

/// Broadcaster stub that definitively rejects every transaction, for the rejected-broadcast cleanup
/// paths. Build + sign run for real; only the network says no.
struct RejectingBroadcaster;

#[async_trait::async_trait]
impl TransactionBroadcaster for RejectingBroadcaster {
    async fn broadcast(
        &self,
        _transaction: &dashcore::Transaction,
    ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
        Err(crate::broadcaster::BroadcastError::Rejected {
            reason: "test rejection".to_string(),
        })
    }
}

fn with_rejecting_broadcaster(
    real: &IdentityWallet<SpvBroadcaster>,
) -> IdentityWallet<RejectingBroadcaster> {
    with_identity_broadcaster(real, RejectingBroadcaster)
}

fn with_identity_broadcaster<B: TransactionBroadcaster>(
    real: &IdentityWallet<SpvBroadcaster>,
    broadcaster: B,
) -> IdentityWallet<B> {
    IdentityWallet {
        core: Arc::new(core_with(&real.core, broadcaster)),
        asset_locks: Arc::clone(&real.asset_locks),
        persister: real.persister.clone(),
        operations: Arc::clone(&real.operations),
    }
}

async fn fund_bip44_account_0<P: PlatformWalletPersistence + 'static>(
    manager: &Arc<PlatformWalletManager<P>>,
    wallet_id: WalletId,
    txid_byte: u8,
    value_duffs: u64,
) {
    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = wallet.identity();
    let mut wm = iw.core.wallet_manager.write().await;
    let info = wm.info_mut(&wallet_id);
    let account = info
        .core_wallet
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .unwrap();
    let address_info = account
        .managed_account_type()
        .address_pools()
        .first()
        .expect("BIP-44 account has an address pool")
        .addresses()
        .values()
        .next()
        .expect("pool has at least one derived address")
        .clone();
    let txid = dashcore::Txid::from_slice(&[txid_byte; 32]).unwrap();
    let outpoint = dashcore::OutPoint { txid, vout: 0 };
    account.utxos.insert(
        outpoint,
        key_wallet::Utxo {
            outpoint,
            txout: dashcore::TxOut {
                value: value_duffs,
                script_pubkey: address_info.address.script_pubkey(),
            },
            address: address_info.address.clone(),
            height: 100,
            is_coinbase: false,
            is_confirmed: true,
            is_instantlocked: false,
            is_locked: false,
            is_trusted: false,
        },
    );
}

async fn register_sender_and_external_account() -> (
    Arc<PlatformWalletManager<RecordingPersister>>,
    Arc<RecordingPersister>,
    WalletId,
    Identifier,
    Identifier,
) {
    let (manager, persister, wallet_id) = make_wallet().await;
    let (owner_id, contact_id) =
        install_sender_and_external_account(&manager, &persister, wallet_id).await;
    (manager, persister, wallet_id, owner_id, contact_id)
}

async fn install_sender_and_external_account(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    persister: &Arc<RecordingPersister>,
    wallet_id: WalletId,
) -> (Identifier, Identifier) {
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    let iw = wallet_arc.identity();

    let owner_id = identifier(0x11);
    let contact_id = identifier(0x22);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &fixtures::writer(wallet_id, persister),
            )
            .unwrap();
    }

    let shared_key = [0x55u8; 32];
    let encrypted = encrypted_contact_xpub(&owner_id, &contact_id, &shared_key);
    let contact = bare_identity([0x22; 32]);
    iw.dashpay()
        .register_external_contact_account(
            &owner_id,
            &contact,
            &encrypted,
            zeroize::Zeroizing::new(shared_key),
        )
        .await
        .unwrap();

    (owner_id, contact_id)
}

#[tokio::test]
async fn send_payment_reports_exact_fee_folding_dropped_dust_change() {
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;

    let amount = 50_000u64;
    let funded = amount + 22_900;
    fund_bip44_account_0(&manager, wallet_id, 0xA1, funded).await;

    let (signer, provider) = test_signer_and_provider();

    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = with_accepting_broadcaster(wallet.identity());

    let (_txid, entry, fee) = iw
        .dashpay()
        .send_payment(&owner_id, &contact_id, amount, None, &signer, &provider)
        .await
        .unwrap();

    assert_eq!(fee, funded - amount);
    assert_eq!(entry.amount_duffs, amount);
}

#[tokio::test]
async fn should_report_funds_awaiting_finality_for_a_contact_payment_over_waiting_coins() {
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let funded = 500_000u64;
    fund_bip44_account_0(&manager, wallet_id, 0xF1, funded).await;

    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = with_accepting_broadcaster(wallet.identity());
    let wallet_manager = Arc::clone(&iw.core.wallet_manager);
    let set_finality = |is_confirmed: bool, is_instantlocked: bool| {
        let wallet_manager = Arc::clone(&wallet_manager);
        async move {
            let mut wm = wallet_manager.write().await;
            let info = wm.info_mut(&wallet_id);
            let account = info
                .core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap();
            for utxo in account.utxos.values_mut() {
                utxo.is_confirmed = is_confirmed;
                utxo.is_instantlocked = is_instantlocked;
            }
        }
    };

    let (signer, provider) = test_signer_and_provider();

    set_finality(false, false).await;
    let err = iw
        .dashpay()
        .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
        .await
        .unwrap_err();
    assert_matches!(
            err,
            PlatformWalletError::CoreFundsAwaitingFinality { waiting } if waiting == funded);

    set_finality(false, true).await;
    iw.dashpay()
        .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
        .await
        .unwrap();
}

#[tokio::test]
async fn send_payment_reports_size_fee_when_change_is_emitted() {
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;

    let amount = 50_000u64;
    let funded = amount + 23_600;
    fund_bip44_account_0(&manager, wallet_id, 0xB2, funded).await;

    let (signer, provider) = test_signer_and_provider();

    let wallet = manager.registered_wallet(&wallet_id).await;
    let iw = with_accepting_broadcaster(wallet.identity());

    let (_txid, _entry, fee) = iw
        .dashpay()
        .send_payment(&owner_id, &contact_id, amount, None, &signer, &provider)
        .await
        .unwrap();

    assert!(
        fee < funded - amount,
        "with a change output emitted the fee must be smaller than V − A \
         (the change absorbs the remainder), got fee={fee}, V−A={}",
        funded - amount
    );
    assert_eq!(fee, 22_600);
}

/// A payment to a contact is stored before it is sent, like any other.
#[tokio::test]
async fn should_send_a_contact_payment_only_once_it_is_stored() {
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    fund_bip44_account_0(&manager, wallet_id, 0xE7, 1_000_000).await;
    let (signer, provider) = test_signer_and_provider();
    let store = Arc::new(
        crate::test_support::RecordingPersister::new()
            .attesting(PersistenceCapabilities::DURABLE_SENDS),
    );
    let wallet = manager.registered_wallet(&wallet_id).await;
    let mut iw = with_accepting_broadcaster(wallet.identity());
    let core = CoreWallet::clone(&iw.core);
    iw.core = Arc::new(core.with_persister(fixtures::writer(wallet_id, &store)));
    let pay = || async {
        iw.dashpay()
            .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
            .await
    };

    store.fail_next_store(PersistenceErrorKind::Transient);
    let refused = pay().await;
    assert_matches!(refused, Err(PlatformWalletError::TransactionBroadcast(_)));
    assert!(store.committed(&wallet_id).is_empty());

    let (txid, ..) = pay().await.expect("the refused payment freed its coin");
    let first = store.committed(&wallet_id).remove(0).core.unwrap();
    let stored: Vec<_> = first.pending_broadcasts.keys().copied().collect();
    assert_eq!(stored, [txid]);
}

fn core_with<Bc: TransactionBroadcaster>(
    real: &CoreWallet<SpvBroadcaster>,
    broadcaster: Bc,
) -> CoreWallet<Bc> {
    core_with_shared(real, Arc::new(broadcaster))
}

fn core_with_shared<Bc: TransactionBroadcaster>(
    real: &CoreWallet<SpvBroadcaster>,
    broadcaster: Arc<Bc>,
) -> CoreWallet<Bc> {
    CoreWallet::new(
        Arc::clone(&real.sdk),
        Arc::clone(&real.wallet_manager),
        real.wallet_id,
        broadcaster,
        Arc::clone(real.generation()),
    )
    .with_outbox(Arc::clone(&real.outbox))
}

fn test_signer_and_provider() -> (WalletSigner, SeedCryptoProvider) {
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    (
        seed_signer(*seed),
        SeedCryptoProvider::from_seed(*seed, Network::Testnet),
    )
}

async fn external_used_indices<P: PlatformWalletPersistence + 'static>(
    manager: &Arc<PlatformWalletManager<P>>,
    wallet_id: WalletId,
    owner_id: Identifier,
    contact_id: Identifier,
) -> Vec<u32> {
    let wallet = manager.registered_wallet(&wallet_id).await;
    let wm = wallet.identity().core.wallet_manager.read().await;
    let info = wm.info(&wallet_id);
    let account = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get(&account_key(owner_id, contact_id))
        .unwrap();
    let pools = account.managed_account_type().address_pools();
    let mut used: Vec<u32> = pools
        .first()
        .unwrap()
        .addresses()
        .values()
        .filter(|info| info.is_used())
        .map(|info| info.index)
        .collect();
    used.sort_unstable();
    used
}

fn persisted_external_pool_snapshots(persister: &RecordingPersister) -> usize {
    persister
        .stores
        .lock()
        .unwrap()
        .iter()
        .flat_map(|(_, changeset)| changeset.account_address_pools.iter())
        .filter(|entry| {
            matches!(
                entry.account_type,
                key_wallet::account::AccountType::DashpayExternalAccount { .. }
            )
        })
        .count()
}

fn payment_script(tx: &dashcore::Transaction, amount_duffs: u64) -> dashcore::ScriptBuf {
    let mut paying = tx
        .output
        .iter()
        .filter(|output| output.value == amount_duffs);
    let output = paying.next().unwrap();
    assert!(paying.next().is_none());
    output.script_pubkey.clone()
}

/// Broadcaster stub whose outcome is unknown: the transaction may have
/// reached the network.
struct MaybeSentBroadcaster;

#[async_trait::async_trait]
impl TransactionBroadcaster for MaybeSentBroadcaster {
    async fn broadcast(
        &self,
        _transaction: &dashcore::Transaction,
    ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
        Err(crate::broadcaster::BroadcastError::MaybeSent {
            reason: "test timeout".to_string(),
        })
    }
}

async fn observe_foreign_payment_then_evict<P: PlatformWalletPersistence + 'static>(
    manager: &Arc<PlatformWalletManager<P>>,
    wallet_id: WalletId,
    owner_id: Identifier,
    contact_id: Identifier,
    address: &dashcore::Address,
    txid_byte: u8,
) {
    use key_wallet::transaction_checking::{
        BlockInfo, TransactionContext, WalletTransactionChecker,
    };

    let wallet = manager.registered_wallet(&wallet_id).await;
    let mut wm = wallet.identity().core.wallet_manager.write().await;
    let (core_wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
    let tx = fixtures::transaction(
        2,
        vec![dashcore::TxIn {
            previous_output: dashcore::OutPoint::new(
                dashcore::Txid::from_slice(&[txid_byte; 32]).unwrap(),
                0,
            ),
            ..Default::default()
        }],
        vec![dashcore::TxOut {
            value: 30_000,
            script_pubkey: address.script_pubkey(),
        }],
    );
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
    assert!(result.is_relevant);
    let account = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get_mut(&account_key(owner_id, contact_id))
        .unwrap();
    account.transactions_mut().clear();
}

#[tokio::test]
async fn should_send_the_transaction_whose_fee_the_prepared_payment_showed() {
    let sender = FundedSender::new(0xD1).await;
    let iw = sender.wallet.identity();
    let core = core_with(sender.wallet.core(), AcceptingBroadcaster);

    sender.persister.stores.lock().unwrap().clear();
    let prepared = sender.prepare(&core, 50_000).await.unwrap();
    let fee = prepared.fee_duffs();
    let prepared_txid = prepared.txid();
    assert!(fee > 0);
    assert_eq!(prepared.total_duffs(), 50_000 + fee);
    assert_eq!(sender.stored_snapshots(), 0);
    assert!(sender.used_indices().await.is_empty());

    let (txid, entry, sent_fee) = iw.dashpay().send_prepared_payment(prepared).await.unwrap();
    assert_eq!(txid, prepared_txid);
    assert_eq!(sent_fee, fee);
    assert_eq!(entry.amount_duffs, 50_000);
    assert_eq!(sender.used_indices().await, vec![0]);
    assert_eq!(sender.stored_snapshots(), 2);
    let recorded = {
        let wm = iw.core.wallet_manager.read().await;
        wm.get_wallet_info(&sender.wallet_id)
            .and_then(|info| info.identity_manager.managed_identity(&sender.owner_id))
            .map(|identity| identity.dashpay().payments.contains_key(&txid.to_string()))
    };
    assert_eq!(recorded, Some(true));
}

/// The contact's request through a key exchange came while a payment to the address of their older
/// one waited to be confirmed: it is not sent, and its inputs are free again.
#[tokio::test]
async fn should_not_send_a_prepared_payment_the_contact_no_longer_takes() {
    let sender = FundedSender::new(0xD7).await;
    let iw = sender.wallet.identity();
    let core = core_with(sender.wallet.core(), AcceptingBroadcaster);
    let prepared = sender.prepare(&core, 100_000).await.unwrap();

    let through_key_exchange = ContactRequest::new(
        sender.contact_id,
        sender.owner_id,
        0,
        0,
        7,
        Vec::new(),
        0,
        1_800_000_000_000,
    );
    {
        let mut info = iw.core.ledger().write().await.unwrap();
        info.identity_manager
            .managed_identity_mut(&sender.owner_id)
            .unwrap()
            .track_request_through_key_exchange(through_key_exchange, None, None, &iw.persister)
            .unwrap();
    }

    let refusal = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .expect_err("not sent")
        .to_string();
    assert!(refusal.contains("came through a key exchange"), "{refusal}");
    assert!(sender.used_indices().await.is_empty());

    // The same inputs take another payment
    {
        let mut info = iw.core.ledger().write().await.unwrap();
        info.identity_manager
            .managed_identity_mut(&sender.owner_id)
            .unwrap()
            .remove_incoming_contact_request(&sender.contact_id);
    }
    let again = sender.prepare(&core, 100_000).await.unwrap();
    iw.dashpay().abandon_prepared_payment(again).await;
}

#[tokio::test]
async fn should_free_inputs_and_persist_nothing_when_a_prepared_payment_is_abandoned() {
    let sender = FundedSender::new(0xD2).await;
    let iw = sender.wallet.identity();
    let core = core_with(sender.wallet.core(), AcceptingBroadcaster);

    sender.persister.stores.lock().unwrap().clear();
    let first = sender.prepare(&core, 100_000).await.unwrap();
    let first_output = payment_script(first.transaction(), 100_000);

    let blocked = sender.prepare(&core, 100_000).await;
    assert!(blocked.is_err());

    iw.dashpay().abandon_prepared_payment(first).await;
    assert!(sender.used_indices().await.is_empty());
    assert_eq!(sender.stored_snapshots(), 0);

    let again = sender.prepare(&core, 100_000).await.unwrap();
    assert_eq!(payment_script(again.transaction(), 100_000), first_output);
    iw.dashpay().abandon_prepared_payment(again).await;
}

#[tokio::test]
async fn should_refuse_a_second_payment_prepared_to_the_same_address() {
    let sender = FundedSender::new(0xD6).await;
    let iw = sender.wallet.identity();
    let core = core_with(sender.wallet.core(), AcceptingBroadcaster);

    let first = sender.prepare(&core, 30_000).await.unwrap();
    iw.dashpay().send_prepared_payment(first).await.unwrap();
    fund_bip44_account_0(&sender.manager, sender.wallet_id, 0xD7, 120_000).await;
    let second = sender.prepare(&core, 30_000).await.unwrap();
    assert_eq!(sender.used_indices().await, vec![0]);

    fund_bip44_account_0(&sender.manager, sender.wallet_id, 0xD8, 120_000).await;
    let third = sender.prepare(&core, 30_000).await.unwrap();
    assert_eq!(
        payment_script(second.transaction(), 30_000),
        payment_script(third.transaction(), 30_000)
    );
    iw.dashpay().send_prepared_payment(second).await.unwrap();
    let err = iw.dashpay().send_prepared_payment(third).await.unwrap_err();
    assert_matches!(err, PlatformWalletError::PreparedPaymentAddressTaken(_));
    assert_eq!(sender.used_indices().await.len(), 2);
    let retry = sender.prepare(&core, 30_000).await.unwrap();
    iw.dashpay().abandon_prepared_payment(retry).await;
}

#[tokio::test]
async fn should_keep_an_address_paid_meanwhile_used_after_its_record_is_evicted() {
    let sender = FundedSender::new(0xD5).await;
    let iw = sender.wallet.identity();
    let core = core_with(sender.wallet.core(), AcceptingBroadcaster);
    let address_of = |prepared: &crate::PreparedDashPayPayment<AcceptingBroadcaster>| {
        dashcore::Address::from_script(
            &payment_script(prepared.transaction(), 50_000),
            Network::Testnet,
        )
        .unwrap()
    };

    let prepared = sender.prepare(&core, 50_000).await.unwrap();
    let paid = address_of(&prepared);
    observe_foreign_payment_then_evict(
        &sender.manager,
        sender.wallet_id,
        sender.owner_id,
        sender.contact_id,
        &paid,
        0xE1,
    )
    .await;
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::PreparedPaymentAddressTaken(_));
    assert_eq!(sender.used_indices().await, vec![0]);

    let prepared = sender.prepare(&core, 50_000).await.unwrap();
    let paid_next = address_of(&prepared);
    assert_ne!(paid_next, paid);
    observe_foreign_payment_then_evict(
        &sender.manager,
        sender.wallet_id,
        sender.owner_id,
        sender.contact_id,
        &paid_next,
        0xE2,
    )
    .await;
    iw.dashpay().abandon_prepared_payment(prepared).await;
    assert_eq!(sender.used_indices().await.len(), 2);
}

#[tokio::test]
async fn should_refuse_and_mark_an_available_address_a_record_pays() {
    let sender = FundedSender::new(0xDB).await;
    let iw = sender.wallet.identity();
    let core = core_with(sender.wallet.core(), AcceptingBroadcaster);

    let prepared = sender.prepare(&core, 50_000).await.unwrap();
    let paid_script = payment_script(prepared.transaction(), 50_000);
    let paid_address = dashcore::Address::from_script(&paid_script, Network::Testnet).unwrap();
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&sender.wallet_id);
        let account = info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .get_mut(&account_key(sender.owner_id, sender.contact_id))
            .unwrap();
        let record = tx_record_with_outputs(
            TransactionContext::Mempool,
            vec![(
                paid_address,
                30_000,
                key_wallet::managed_account::transaction_record::OutputRole::Sent,
            )],
        );
        account.transactions_mut().insert(record.txid, record);
    }

    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::PreparedPaymentAddressTaken(_));
    assert_eq!(sender.used_indices().await, vec![0]);
    let next = sender.prepare(&core, 50_000).await.unwrap();
    assert_ne!(payment_script(next.transaction(), 50_000), paid_script);
    iw.dashpay().abandon_prepared_payment(next).await;
}

#[tokio::test]
async fn should_return_inputs_and_address_when_a_prepared_payment_is_rejected() {
    let sender = FundedSender::new(0xD3).await;
    let iw = sender.wallet.identity();

    let rejecting = core_with(sender.wallet.core(), RejectingBroadcaster);
    let prepared = sender.prepare(&rejecting, 100_000).await.unwrap();
    let rejected_output = payment_script(prepared.transaction(), 100_000);
    sender.persister.stores.lock().unwrap().clear();
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::TransactionBroadcast(_));
    assert!(sender.used_indices().await.is_empty());
    assert_eq!(sender.stored_snapshots(), 2);

    let accepting = core_with(sender.wallet.core(), AcceptingBroadcaster);
    let retry = sender.prepare(&accepting, 100_000).await.unwrap();
    assert_eq!(
        payment_script(retry.transaction(), 100_000),
        rejected_output
    );
    iw.dashpay().send_prepared_payment(retry).await.unwrap();
}

/// Both ways to pay a contact give the coins and the address back once another transaction won.
#[tokio::test]
async fn should_return_inputs_and_address_of_a_superseded_payment() {
    let winner = dashcore::Txid::from_byte_array([0xee; 32]);
    for prepared in [false, true] {
        let sender = FundedSender::new(0xD4).await;
        let broadcaster = UnansweredBroadcaster::default();
        broadcaster.sweep_meanwhile(sender.wallet.core().generation(), winner);
        let iw = with_identity_broadcaster(sender.wallet.identity(), broadcaster);

        let sent = if prepared {
            let payment = sender.prepare(&iw.core, 100_000).await.unwrap();
            iw.dashpay().send_prepared_payment(payment).await.map(drop)
        } else {
            let (owner, contact) = (&sender.owner_id, &sender.contact_id);
            iw.dashpay()
                .send_payment(
                    owner,
                    contact,
                    100_000,
                    None,
                    &sender.signer,
                    &sender.provider,
                )
                .await
                .map(drop)
        };

        assert_matches!(
            sent,
            Err(PlatformWalletError::TransactionSuperseded { by, .. }) if by == winner
        );
        assert!(sender.used_indices().await.is_empty());
        let next = sender.prepare(&iw.core, 100_000).await.unwrap();
        iw.dashpay().abandon_prepared_payment(next).await;
    }
}

#[tokio::test]
async fn should_keep_address_and_inputs_when_a_prepared_payment_maybe_sent() {
    let sender = FundedSender::new(0xD9).await;
    let iw = sender.wallet.identity();
    let core = core_with(sender.wallet.core(), MaybeSentBroadcaster);

    let prepared = sender.prepare(&core, 100_000).await.unwrap();
    sender.persister.stores.lock().unwrap().clear();
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::TransactionBroadcastUnconfirmed(_));
    assert_eq!(sender.used_indices().await, vec![0]);
    assert_eq!(sender.stored_snapshots(), 2);
    let accepting = core_with(sender.wallet.core(), AcceptingBroadcaster);
    let again = sender.prepare(&accepting, 100_000).await;
    assert!(matches!(
        again,
        Err(PlatformWalletError::CorePooledInsufficientFunds {
            available: Some(0),
            ..
        })
    ));
}

#[tokio::test]
async fn should_return_the_address_when_a_prepared_reservation_cannot_be_stored() {
    let sender = FundedSender::new(0xDA).await;
    let iw = sender.wallet.identity();
    let core = core_with(sender.wallet.core(), AcceptingBroadcaster);

    let prepared = sender.prepare(&core, 100_000).await.unwrap();
    let first_output = payment_script(prepared.transaction(), 100_000);
    *sender.persister.fail_stores.lock().unwrap() = true;
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .unwrap_err();
    *sender.persister.fail_stores.lock().unwrap() = false;
    assert_matches!(err, PlatformWalletError::PersisterStore(_));
    assert!(sender.used_indices().await.is_empty());
    let retry = sender.prepare(&core, 100_000).await.unwrap();
    assert_eq!(payment_script(retry.transaction(), 100_000), first_output);
    iw.dashpay().abandon_prepared_payment(retry).await;
}

#[tokio::test]
async fn should_refuse_a_stale_prepared_payment_before_the_mark() {
    let sender = FundedSender::new(0xD4).await;
    let iw = sender.wallet.identity();
    let core = core_with(sender.wallet.core(), RejectingBroadcaster);

    let prepared = sender.prepare(&core, 100_000).await.unwrap();
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&sender.wallet_id);
        let height = info.core_wallet.last_processed_height();
        info.core_wallet.update_last_processed_height(
            height + crate::wallet::reservations::RESERVATION_MAX_AGE_BLOCKS,
        );
    }
    sender.persister.stores.lock().unwrap().clear();
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::StaleReservation);
    assert!(sender.used_indices().await.is_empty());
    assert_eq!(sender.stored_snapshots(), 0);
    let accepting = core_with(sender.wallet.core(), AcceptingBroadcaster);
    let again = sender.prepare(&accepting, 100_000).await.unwrap();
    iw.dashpay().abandon_prepared_payment(again).await;
}

/// Rejects every transaction, after letting the wallet observe — and
/// evict — another device's payment to the contact address the
/// transaction pays: the observation lands while the send is in flight.
struct ForeignPaymentThenRejectBroadcaster {
    manager: Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
    owner_id: Identifier,
    contact_id: Identifier,
    address: dashcore::Address,
}

#[async_trait::async_trait]
impl TransactionBroadcaster for ForeignPaymentThenRejectBroadcaster {
    async fn broadcast(
        &self,
        _transaction: &dashcore::Transaction,
    ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
        observe_foreign_payment_then_evict(
            &self.manager,
            self.wallet_id,
            self.owner_id,
            self.contact_id,
            &self.address,
            0xE3,
        )
        .await;
        Err(crate::broadcaster::BroadcastError::Rejected {
            reason: "test rejection".to_string(),
        })
    }
}

/// Accepts every transaction, recording whether the last stored contact pool had the payment's
/// address reserved when it ran.
struct DurabilityProbeBroadcaster {
    persister: Arc<RecordingPersister>,
    seen: Mutex<Option<bool>>,
}

#[async_trait::async_trait]
impl TransactionBroadcaster for DurabilityProbeBroadcaster {
    async fn broadcast(
        &self,
        transaction: &dashcore::Transaction,
    ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
        use key_wallet::managed_account::address_pool::AddressState;

        let reserved = self
            .persister
            .stores
            .lock()
            .unwrap()
            .iter()
            .rev()
            .flat_map(|(_, changeset)| changeset.account_address_pools.iter())
            .find(|entry| {
                matches!(
                    entry.account_type,
                    key_wallet::account::AccountType::DashpayExternalAccount { .. }
                )
            })
            .is_some_and(|entry| {
                entry.addresses.iter().any(|info| {
                    matches!(info.state, AddressState::Reserved { .. })
                        && transaction
                            .output
                            .iter()
                            .any(|output| output.script_pubkey == info.address.script_pubkey())
                })
            });
        *self.seen.lock().unwrap() = Some(reserved);
        Ok(transaction.txid())
    }
}

#[tokio::test]
async fn should_durably_reserve_a_prepared_payment_before_the_broadcast() {
    let sender = FundedSender::new(0xDC).await;
    let iw = sender.wallet.identity();
    let probe = Arc::new(DurabilityProbeBroadcaster {
        persister: Arc::clone(&sender.persister),
        seen: Mutex::new(None),
    });
    let core = core_with_shared(sender.wallet.core(), Arc::clone(&probe));

    let prepared = sender.prepare(&core, 50_000).await.unwrap();
    iw.dashpay().send_prepared_payment(prepared).await.unwrap();
    assert_eq!(*probe.seen.lock().unwrap(), Some(true));
}

#[tokio::test]
async fn should_send_nothing_when_a_prepared_reservation_cannot_be_stored() {
    let sender = FundedSender::new(0xDD).await;
    let iw = sender.wallet.identity();
    let probe = Arc::new(DurabilityProbeBroadcaster {
        persister: Arc::clone(&sender.persister),
        seen: Mutex::new(None),
    });
    let core = core_with_shared(sender.wallet.core(), Arc::clone(&probe));

    let prepared = sender.prepare(&core, 100_000).await.unwrap();
    let first_output = payment_script(prepared.transaction(), 100_000);
    *sender.persister.fail_stores.lock().unwrap() = true;
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .unwrap_err();
    *sender.persister.fail_stores.lock().unwrap() = false;
    assert_matches!(
            &err,
            PlatformWalletError::PersisterStore(source)
                if source.kind() == Some(PersistenceErrorKind::Transient));
    assert!(probe.seen.lock().unwrap().is_none());
    assert!(sender.used_indices().await.is_empty());
    let retry = sender.prepare(&core, 100_000).await.unwrap();
    assert_eq!(payment_script(retry.transaction(), 100_000), first_output);
    iw.dashpay().abandon_prepared_payment(retry).await;
}

#[tokio::test]
async fn should_send_nothing_when_a_send_s_reservation_is_refused() {
    let sender = FundedSender::new(0xD2).await;
    let iw = sender.wallet.identity();
    let sending = with_identity_broadcaster(
        iw,
        DurabilityProbeBroadcaster {
            persister: Arc::clone(&sender.persister),
            seen: Mutex::new(None),
        },
    );
    *sender.persister.refuse_stores.lock().unwrap() = true;
    let err = sending
        .dashpay()
        .send_payment(
            &sender.owner_id,
            &sender.contact_id,
            100_000,
            None,
            &sender.signer,
            &sender.provider,
        )
        .await
        .unwrap_err();
    assert_matches!(
            &err,
            PlatformWalletError::PersisterStore(source)
                if source.kind() == Some(PersistenceErrorKind::Fatal));
    *sender.persister.refuse_stores.lock().unwrap() = false;
    assert!(sending.core.broadcaster.seen.lock().unwrap().is_none());
    assert!(sender.used_indices().await.is_empty());
    sending
        .dashpay()
        .send_payment(
            &sender.owner_id,
            &sender.contact_id,
            100_000,
            None,
            &sender.signer,
            &sender.provider,
        )
        .await
        .unwrap();
    assert_eq!(*sending.core.broadcaster.seen.lock().unwrap(), Some(true));
    assert_eq!(sender.used_indices().await, vec![0]);
}

/// Broadcaster that, while it holds the transaction, checks whether a
/// teardown of the funding generation could start, then accepts it.
struct TeardownProbeBroadcaster {
    generation: Arc<crate::wallet::core::WalletGeneration>,
    teardown_blocked: Arc<Mutex<Option<bool>>>,
}

#[async_trait::async_trait]
impl TransactionBroadcaster for TeardownProbeBroadcaster {
    async fn broadcast(
        &self,
        transaction: &dashcore::Transaction,
    ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
        let blocked =
            tokio::time::timeout(Duration::from_millis(200), self.generation.teardown_guard())
                .await
                .is_err();
        *self.teardown_blocked.lock().unwrap() = Some(blocked);
        Ok(transaction.txid())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_hold_the_lifecycle_gate_through_a_prepared_broadcast() {
    let sender = FundedSender::new(0xDE).await;
    let iw = sender.wallet.identity();
    let teardown_blocked = Arc::new(Mutex::new(None));
    let core = core_with(
        sender.wallet.core(),
        TeardownProbeBroadcaster {
            generation: Arc::clone(sender.wallet.core().generation()),
            teardown_blocked: Arc::clone(&teardown_blocked),
        },
    );

    let prepared = sender.prepare(&core, 50_000).await.unwrap();
    iw.dashpay().send_prepared_payment(prepared).await.unwrap();
    assert_eq!(*teardown_blocked.lock().unwrap(), Some(true));
}

#[tokio::test]
async fn should_refuse_a_removed_wallets_prepared_payment_before_the_network() {
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.registered_wallet(&wallet_id).await;
    fund_bip44_account_0(&manager, wallet_id, 0xDF, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let core = core_with(wallet_arc.core(), RejectingBroadcaster);
    let prepared = wallet_arc
        .test_dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            50_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();

    manager.remove_wallet(&wallet_id).await.unwrap();
    let err = wallet_arc
        .test_dashpay()
        .send_prepared_payment(prepared)
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::WalletRemovedBeforeSend(_));
}

/// A removed wallet's handle that reserves a contact's payment address is refused before anything
/// is built: the refusal is classed `NotSent`, so a host may pay again through the current wallet.
#[tokio::test]
async fn should_class_a_removed_wallets_payment_address_reservation_as_not_sent() {
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let old = manager.registered_wallet(&wallet_id).await;
    manager.remove_wallet(&wallet_id).await.unwrap();
    let (_signer, provider) = test_signer_and_provider();

    let err = old
        .test_dashpay()
        .reserve_payment_address(&owner_id, &contact_id, &provider)
        .await
        .unwrap_err();
    assert_eq!(
        err.payment_delivery(),
        crate::PaymentDelivery::NotSent,
        "{err:?}"
    );
}

/// A DashPay view kept across a removal must neither prepare nor send a payment through the core
/// handle of the wallet registered again under its id: the payment would change the replacement's
/// state while its records went through the old registration's persister. Both are refused before
/// anything is reserved, stored or broadcast, and the replacement's own view still sends.
#[tokio::test]
async fn should_refuse_a_replacements_payment_through_a_removed_wallets_view() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let old = manager.registered_wallet(&wallet_id).await;
    manager.remove_wallet(&wallet_id).await.unwrap();
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let current = manager.seeded_wallet(Network::Testnet, &seed).await;
    assert_eq!(current.wallet_id(), wallet_id);
    install_sender_and_external_account(&manager, &persister, wallet_id).await;
    fund_bip44_account_0(&manager, wallet_id, 0xE2, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let core = core_with(current.core(), AcceptingBroadcaster);
    let writes = || persister.stores.lock().unwrap().len();

    let before = writes();
    let Err(err) = old
        .test_dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            50_000,
            None,
            &signer,
            &provider,
        )
        .await
    else {
        panic!("a removed wallet's view prepared a payment");
    };
    assert_matches!(err, PlatformWalletError::WalletRemovedBeforeSend(_));
    assert_eq!(writes(), before);

    let prepared = current
        .test_dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            50_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    let before = writes();
    let err = old
        .test_dashpay()
        .send_prepared_payment(prepared)
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::WalletRemovedBeforeSend(_));
    assert_eq!(writes(), before);
    assert!(current
        .state()
        .await
        .managed(&owner_id)
        .dashpay()
        .payments
        .is_empty());

    let prepared = current
        .test_dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            50_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    let (txid, _, _) = current
        .test_dashpay()
        .send_prepared_payment(prepared)
        .await
        .unwrap();
    assert!(current
        .state()
        .await
        .managed(&owner_id)
        .dashpay()
        .payments
        .contains_key(&txid.to_string()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_persist_a_reserved_payout_address_ahead_of_a_paused_prepared_send() {
    let persister = Arc::new(PausingPoolPersister::new());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = identifier(0xAE);
    let contact = identifier(0xBE);
    install_external_account(&manager, wallet_id, owner, contact).await;
    fund_bip44_account_0(&manager, wallet_id, 0xE0, 120_000).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let (signer, provider) = test_signer_and_provider();
    let core = core_with(wallet.core(), AcceptingBroadcaster);
    let prepared = wallet
        .test_dashpay()
        .prepare_payment(&core, &owner, &contact, 50_000, None, &signer, &provider)
        .await
        .unwrap();
    assert!(persister.external_pool_snapshots().is_empty());

    let sending = Arc::clone(&wallet);
    let mut send =
        tokio::spawn(async move { sending.test_dashpay().send_prepared_payment(prepared).await });
    let entered = Arc::clone(&persister);
    assert!(
        tokio::task::spawn_blocking(move || PausingPoolPersister::wait_for(&entered.entered))
            .await
            .unwrap()
    );

    let reserving = Arc::clone(&wallet);
    let mut reserve = tokio::spawn(async move {
        let provider = SeedCryptoProvider::from_seed(
            *Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed(""),
            Network::Testnet,
        );
        reserving
            .test_dashpay()
            .reserve_payment_address(&owner, &contact, &provider)
            .await
    });
    let raced = tokio::time::timeout(Duration::from_millis(500), &mut reserve).await;
    let leaked = persister.external_pool_snapshots();
    PausingPoolPersister::signal(&persister.release);
    assert!(
        raced.is_err(),
        "a competing reservation completed while the send's reservation store was \
         parked: {raced:?}"
    );
    assert!(leaked.is_empty());

    (&mut send).await.unwrap().unwrap();
    let reserved = reserve.await.unwrap().unwrap();
    let snapshots = persister.external_pool_snapshots();
    let taken = |snapshot: &[key_wallet::AddressInfo]| {
        snapshot
            .iter()
            .filter(|info| !info.is_available())
            .map(|info| info.address.clone())
            .collect::<Vec<_>>()
    };
    let last = taken(snapshots.last().unwrap());
    assert_eq!(last.len(), 2);
    assert!(last.contains(&reserved));
}

#[tokio::test]
async fn should_keep_an_address_paid_during_a_prepared_send_after_a_rejection() {
    let sender = FundedSender::new(0xDD).await;
    let iw = sender.wallet.identity();
    let accepting = core_with(sender.wallet.core(), AcceptingBroadcaster);

    let probe = sender.prepare(&accepting, 50_000).await.unwrap();
    let address = dashcore::Address::from_script(
        &payment_script(probe.transaction(), 50_000),
        Network::Testnet,
    )
    .unwrap();
    iw.dashpay().abandon_prepared_payment(probe).await;

    let racing = core_with(
        sender.wallet.core(),
        ForeignPaymentThenRejectBroadcaster {
            manager: Arc::clone(&sender.manager),
            wallet_id: sender.wallet_id,
            owner_id: sender.owner_id,
            contact_id: sender.contact_id,
            address: address.clone(),
        },
    );
    let prepared = sender.prepare(&racing, 50_000).await.unwrap();
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::TransactionBroadcast(_));
    assert_eq!(sender.used_indices().await, vec![0]);
    let stored_used = sender
        .persister
        .stores
        .lock()
        .unwrap()
        .iter()
        .rev()
        .flat_map(|(_, changeset)| changeset.account_address_pools.iter())
        .find(|entry| {
            matches!(
                entry.account_type,
                key_wallet::account::AccountType::DashpayExternalAccount { .. }
            )
        })
        .is_some_and(|entry| {
            entry.addresses.iter().any(|info| {
                info.address.script_pubkey() == address.script_pubkey() && info.is_used()
            })
        });
    assert!(stored_used);
    let next = sender.prepare(&accepting, 50_000).await.unwrap();
    assert_ne!(
        payment_script(next.transaction(), 50_000),
        address.script_pubkey()
    );
    iw.dashpay().abandon_prepared_payment(next).await;
}

#[tokio::test]
async fn should_keep_an_address_paid_during_send_payment_after_a_rejection() {
    let sender = FundedSender::new(0xDE).await;
    let iw = sender.wallet.identity();
    let accepting = core_with(sender.wallet.core(), AcceptingBroadcaster);

    let address = next_send_address(iw, &accepting, sender.owner_id, sender.contact_id).await;

    let racing = with_identity_broadcaster(
        iw,
        ForeignPaymentThenRejectBroadcaster {
            manager: Arc::clone(&sender.manager),
            wallet_id: sender.wallet_id,
            owner_id: sender.owner_id,
            contact_id: sender.contact_id,
            address: address.clone(),
        },
    );
    let err = racing
        .dashpay()
        .send_payment(
            &sender.owner_id,
            &sender.contact_id,
            50_000,
            None,
            &sender.signer,
            &sender.provider,
        )
        .await
        .unwrap_err();
    assert_matches!(err, PlatformWalletError::TransactionBroadcast(_));
    assert_eq!(sender.used_indices().await, vec![0]);
    let stored_used = sender
        .persister
        .stores
        .lock()
        .unwrap()
        .iter()
        .rev()
        .flat_map(|(_, changeset)| changeset.account_address_pools.iter())
        .find(|entry| {
            matches!(
                entry.account_type,
                key_wallet::account::AccountType::DashpayExternalAccount { .. }
            )
        })
        .is_some_and(|entry| {
            entry.addresses.iter().any(|info| {
                info.address.script_pubkey() == address.script_pubkey() && info.is_used()
            })
        });
    assert!(stored_used);
    let next = sender.prepare(&accepting, 50_000).await.unwrap();
    assert_ne!(
        payment_script(next.transaction(), 50_000),
        address.script_pubkey()
    );
    iw.dashpay().abandon_prepared_payment(next).await;
}

async fn next_send_address(
    iw: &IdentityWallet<SpvBroadcaster>,
    core: &CoreWallet<AcceptingBroadcaster>,
    owner_id: Identifier,
    contact_id: Identifier,
) -> dashcore::Address {
    let (signer, provider) = test_signer_and_provider();
    let probe = prepare(iw, core, owner_id, contact_id, 50_000, &signer, &provider)
        .await
        .unwrap();
    let address = dashcore::Address::from_script(
        &payment_script(probe.transaction(), 50_000),
        Network::Testnet,
    )
    .unwrap();
    iw.dashpay().abandon_prepared_payment(probe).await;
    address
}

async fn plant_resident_contact_payment(
    iw: &IdentityWallet<SpvBroadcaster>,
    wallet_id: WalletId,
    owner_id: Identifier,
    contact_id: Identifier,
    paid: &dashcore::Address,
) {
    let mut wm = iw.core.wallet_manager.write().await;
    let info = wm.info_mut(&wallet_id);
    let account = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get_mut(&account_key(owner_id, contact_id))
        .unwrap();
    let record = tx_record_with_outputs(
        TransactionContext::Mempool,
        vec![(
            paid.clone(),
            30_000,
            key_wallet::managed_account::transaction_record::OutputRole::Sent,
        )],
    );
    account.transactions_mut().insert(record.txid, record);
}

#[tokio::test]
async fn should_release_inputs_and_address_when_send_payment_cannot_store_its_reservation() {
    let sender = FundedSender::new(0xDF).await;
    let iw = sender.wallet.identity();
    let accepting = core_with(sender.wallet.core(), AcceptingBroadcaster);
    let address = next_send_address(iw, &accepting, sender.owner_id, sender.contact_id).await;

    let iw_send = with_accepting_broadcaster(iw);
    *sender.persister.fail_stores.lock().unwrap() = true;
    let err = iw_send
        .dashpay()
        .send_payment(
            &sender.owner_id,
            &sender.contact_id,
            100_000,
            None,
            &sender.signer,
            &sender.provider,
        )
        .await
        .unwrap_err();
    *sender.persister.fail_stores.lock().unwrap() = false;
    assert_matches!(err, PlatformWalletError::PersisterStore(_));
    assert_eq!(
        next_send_address(iw, &accepting, sender.owner_id, sender.contact_id).await,
        address
    );

    iw_send
        .dashpay()
        .send_payment(
            &sender.owner_id,
            &sender.contact_id,
            100_000,
            None,
            &sender.signer,
            &sender.provider,
        )
        .await
        .unwrap();
    assert_eq!(sender.used_indices().await, vec![0]);
}

#[tokio::test]
async fn should_skip_an_available_address_a_record_pays_in_send_payment() {
    let sender = FundedSender::new(0xE0).await;
    let iw = sender.wallet.identity();
    let accepting = core_with(sender.wallet.core(), AcceptingBroadcaster);
    let paid = next_send_address(iw, &accepting, sender.owner_id, sender.contact_id).await;
    plant_resident_contact_payment(
        iw,
        sender.wallet_id,
        sender.owner_id,
        sender.contact_id,
        &paid,
    )
    .await;

    let iw_send = with_accepting_broadcaster(iw);
    iw_send
        .dashpay()
        .send_payment(
            &sender.owner_id,
            &sender.contact_id,
            50_000,
            None,
            &sender.signer,
            &sender.provider,
        )
        .await
        .unwrap();
    assert_eq!(sender.used_indices().await, vec![0, 1]);
}

#[tokio::test]
async fn should_skip_an_available_address_a_record_pays_in_prepare_payment() {
    let sender = FundedSender::new(0xE4).await;
    let iw = sender.wallet.identity();
    let accepting = core_with(sender.wallet.core(), AcceptingBroadcaster);
    let paid = next_send_address(iw, &accepting, sender.owner_id, sender.contact_id).await;
    plant_resident_contact_payment(
        iw,
        sender.wallet_id,
        sender.owner_id,
        sender.contact_id,
        &paid,
    )
    .await;
    sender.persister.stores.lock().unwrap().clear();

    let prepared = sender.prepare(&accepting, 50_000).await.unwrap();
    assert_ne!(
        payment_script(prepared.transaction(), 50_000),
        paid.script_pubkey()
    );
    assert_eq!(sender.used_indices().await, vec![0]);
    let stored_used = sender
        .persister
        .stores
        .lock()
        .unwrap()
        .iter()
        .flat_map(|(_, changeset)| changeset.account_address_pools.iter())
        .any(|entry| {
            entry
                .addresses
                .iter()
                .any(|info| info.address.script_pubkey() == paid.script_pubkey() && info.is_used())
        });
    assert!(stored_used);
    iw.dashpay().abandon_prepared_payment(prepared).await;
}

async fn external_address_at(
    iw: &IdentityWallet<SpvBroadcaster>,
    wallet_id: WalletId,
    owner_id: Identifier,
    contact_id: Identifier,
    index: u32,
) -> dashcore::Address {
    let wm = iw.core.wallet_manager.read().await;
    wm.info(&wallet_id)
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get(&account_key(owner_id, contact_id))
        .unwrap()
        .managed_account_type()
        .address_pools()
        .first()
        .unwrap()
        .address_at_index(index)
        .unwrap()
}

#[tokio::test]
async fn should_mark_every_consecutive_paid_address_before_preparing() {
    let sender = FundedSender::new(0xE7).await;
    let iw = sender.wallet.identity();
    let accepting = core_with(sender.wallet.core(), AcceptingBroadcaster);
    let _ = next_send_address(iw, &accepting, sender.owner_id, sender.contact_id).await;
    for index in [0, 1] {
        let paid = external_address_at(
            iw,
            sender.wallet_id,
            sender.owner_id,
            sender.contact_id,
            index,
        )
        .await;
        plant_resident_contact_payment(
            iw,
            sender.wallet_id,
            sender.owner_id,
            sender.contact_id,
            &paid,
        )
        .await;
    }
    let third =
        external_address_at(iw, sender.wallet_id, sender.owner_id, sender.contact_id, 2).await;

    let prepared = sender.prepare(&accepting, 50_000).await.unwrap();
    assert_eq!(
        payment_script(prepared.transaction(), 50_000),
        third.script_pubkey()
    );
    assert_eq!(sender.used_indices().await, vec![0, 1]);
    iw.dashpay().abandon_prepared_payment(prepared).await;
}

#[tokio::test]
async fn should_not_mark_a_paid_address_beyond_the_next_available_one() {
    let sender = FundedSender::new(0xE8).await;
    let iw = sender.wallet.identity();
    let accepting = core_with(sender.wallet.core(), AcceptingBroadcaster);
    let first = next_send_address(iw, &accepting, sender.owner_id, sender.contact_id).await;
    let second =
        external_address_at(iw, sender.wallet_id, sender.owner_id, sender.contact_id, 1).await;
    plant_resident_contact_payment(
        iw,
        sender.wallet_id,
        sender.owner_id,
        sender.contact_id,
        &second,
    )
    .await;

    let prepared = sender.prepare(&accepting, 50_000).await.unwrap();
    assert_eq!(
        payment_script(prepared.transaction(), 50_000),
        first.script_pubkey()
    );
    assert!(sender.used_indices().await.is_empty());
    iw.dashpay().abandon_prepared_payment(prepared).await;
}

#[tokio::test]
async fn should_refuse_to_prepare_through_a_removed_wallets_core_handle() {
    let sender = FundedSender::new(0xE9).await;
    let iw = sender.wallet.identity();
    let accepting = core_with(sender.wallet.core(), AcceptingBroadcaster);
    let paid = next_send_address(iw, &accepting, sender.owner_id, sender.contact_id).await;
    plant_resident_contact_payment(
        iw,
        sender.wallet_id,
        sender.owner_id,
        sender.contact_id,
        &paid,
    )
    .await;

    sender
        .manager
        .remove_wallet(&sender.wallet_id)
        .await
        .unwrap();
    sender.persister.stores.lock().unwrap().clear();
    let result = sender.prepare(&accepting, 50_000).await;
    assert!(result.is_err());
    let stored_pool = sender
        .persister
        .stores
        .lock()
        .unwrap()
        .iter()
        .any(|(_, changeset)| !changeset.account_address_pools.is_empty());
    assert!(!stored_pool);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_hold_the_lifecycle_gate_through_a_send_payment_broadcast() {
    let sender = FundedSender::new(0xEA).await;
    let iw = sender.wallet.identity();
    let teardown_blocked = Arc::new(Mutex::new(None));
    let iw_send = with_identity_broadcaster(
        iw,
        TeardownProbeBroadcaster {
            generation: Arc::clone(sender.wallet.core().generation()),
            teardown_blocked: Arc::clone(&teardown_blocked),
        },
    );

    iw_send
        .dashpay()
        .send_payment(
            &sender.owner_id,
            &sender.contact_id,
            50_000,
            None,
            &sender.signer,
            &sender.provider,
        )
        .await
        .unwrap();
    assert_eq!(*teardown_blocked.lock().unwrap(), Some(true));
}

#[tokio::test]
async fn should_fail_the_prepare_when_an_address_found_paid_cannot_be_stored() {
    let sender = FundedSender::new(0xE5).await;
    let iw = sender.wallet.identity();
    let accepting = core_with(sender.wallet.core(), AcceptingBroadcaster);
    let paid = next_send_address(iw, &accepting, sender.owner_id, sender.contact_id).await;
    plant_resident_contact_payment(
        iw,
        sender.wallet_id,
        sender.owner_id,
        sender.contact_id,
        &paid,
    )
    .await;

    *sender.persister.fail_stores.lock().unwrap() = true;
    let err = sender.prepare(&accepting, 50_000).await.err().unwrap();
    assert_matches!(err, PlatformWalletError::PersisterStore(_));
    *sender.persister.fail_stores.lock().unwrap() = false;
    let full = sender.prepare(&accepting, 100_000).await.unwrap();
    iw.dashpay().abandon_prepared_payment(full).await;
}

#[tokio::test]
async fn should_return_the_txid_and_store_the_memo_later_when_send_payment_cannot_store_its_record()
{
    let sender = FundedSender::new(0xE6).await;
    let iw = sender.wallet.identity();

    *sender.persister.fail_payment_records.lock().unwrap() = true;
    let (txid, entry, _fee) = with_accepting_broadcaster(iw)
        .dashpay()
        .send_payment(
            &sender.owner_id,
            &sender.contact_id,
            50_000,
            Some("rent".to_string()),
            &sender.signer,
            &sender.provider,
        )
        .await
        .unwrap();
    assert_eq!(entry.amount_duffs, 50_000);

    *sender.persister.fail_payment_records.lock().unwrap() = false;
    sender.wallet.flush_persist().unwrap();
    let stores = sender.persister.stores.lock().unwrap();
    let recorded = stores
        .iter()
        .filter_map(|(_, changeset)| changeset.dashpay_payments_overlay.as_ref())
        .find_map(|overlay| overlay.get(&sender.owner_id)?.get(&txid.to_string()))
        .unwrap();
    assert_eq!(recorded.memo.as_deref(), Some("rent"));
}

#[tokio::test]
async fn should_store_an_address_found_paid_even_when_the_send_build_fails() {
    let sender = FundedSender::new(0xE1).await;
    let iw = sender.wallet.identity();
    let accepting = core_with(sender.wallet.core(), AcceptingBroadcaster);
    let paid = next_send_address(iw, &accepting, sender.owner_id, sender.contact_id).await;
    plant_resident_contact_payment(
        iw,
        sender.wallet_id,
        sender.owner_id,
        sender.contact_id,
        &paid,
    )
    .await;
    sender.persister.stores.lock().unwrap().clear();

    let iw_send = with_accepting_broadcaster(iw);
    iw_send
        .dashpay()
        .send_payment(
            &sender.owner_id,
            &sender.contact_id,
            10_000_000,
            None,
            &sender.signer,
            &sender.provider,
        )
        .await
        .unwrap_err();
    let stored_used = sender
        .persister
        .stores
        .lock()
        .unwrap()
        .iter()
        .flat_map(|(_, changeset)| changeset.account_address_pools.iter())
        .any(|entry| {
            entry
                .addresses
                .iter()
                .any(|info| info.address.script_pubkey() == paid.script_pubkey() && info.is_used())
        });
    assert!(stored_used);
}

#[tokio::test]
async fn should_report_a_failed_store_of_an_address_found_paid_in_send_payment() {
    let sender = FundedSender::new(0xE3).await;
    let iw = sender.wallet.identity();
    let accepting = core_with(sender.wallet.core(), AcceptingBroadcaster);
    let paid = next_send_address(iw, &accepting, sender.owner_id, sender.contact_id).await;
    plant_resident_contact_payment(
        iw,
        sender.wallet_id,
        sender.owner_id,
        sender.contact_id,
        &paid,
    )
    .await;

    *sender.persister.fail_stores.lock().unwrap() = true;
    let err = with_accepting_broadcaster(iw)
        .dashpay()
        .send_payment(
            &sender.owner_id,
            &sender.contact_id,
            10_000_000,
            None,
            &sender.signer,
            &sender.provider,
        )
        .await
        .unwrap_err();
    *sender.persister.fail_stores.lock().unwrap() = false;
    assert_matches!(err, PlatformWalletError::PersisterStore(_));
    assert_eq!(sender.used_indices().await, vec![0]);
}

#[tokio::test]
async fn should_report_a_failed_store_when_a_prepared_payment_is_refused_on_a_paid_address() {
    let sender = FundedSender::new(0xE2).await;
    let iw = sender.wallet.identity();
    let core = core_with(sender.wallet.core(), AcceptingBroadcaster);

    let prepared = sender.prepare(&core, 100_000).await.unwrap();
    let paid = dashcore::Address::from_script(
        &payment_script(prepared.transaction(), 100_000),
        Network::Testnet,
    )
    .unwrap();
    plant_resident_contact_payment(
        iw,
        sender.wallet_id,
        sender.owner_id,
        sender.contact_id,
        &paid,
    )
    .await;
    *sender.persister.fail_stores.lock().unwrap() = true;
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .unwrap_err();
    *sender.persister.fail_stores.lock().unwrap() = false;
    assert_matches!(err, PlatformWalletError::PersisterStore(_));
    assert_eq!(sender.used_indices().await, vec![0]);
    let retry = sender.prepare(&core, 100_000).await.unwrap();
    iw.dashpay().abandon_prepared_payment(retry).await;
}

/// Broadcaster stub that accepts every transaction and keeps a copy, so a
/// send-path test can read the inputs the build selected.
struct RecordingBroadcaster {
    sent: Mutex<Vec<dashcore::Transaction>>,
}

#[async_trait::async_trait]
impl crate::broadcaster::TransactionBroadcaster for RecordingBroadcaster {
    async fn broadcast(
        &self,
        transaction: &dashcore::Transaction,
    ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
        self.sent.lock().unwrap().push(transaction.clone());
        Ok(transaction.txid())
    }
}

#[tokio::test]
async fn should_pay_a_contact_from_the_spare_coin_and_never_the_masternode_collateral() {
    use crate::test_support::{masternode_registration, MASTERNODE_COLLATERAL_DUFFS};
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    const DASH: u64 = 100_000_000;
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    fund_bip44_account_0(&manager, wallet_id, 0xC0, MASTERNODE_COLLATERAL_DUFFS).await;
    fund_bip44_account_0(&manager, wallet_id, 0xC1, 5 * DASH).await;
    let collateral = dashcore::OutPoint {
        txid: dashcore::Txid::from_byte_array([0xC0; 32]),
        vout: 0,
    };
    let spare = dashcore::OutPoint {
        txid: dashcore::Txid::from_byte_array([0xC1; 32]),
        vout: 0,
    };

    let wallet = manager.registered_wallet(&wallet_id).await;
    {
        let mut wm = wallet.identity().core.wallet_manager.write().await;
        wm.check_transaction_in_all_wallets(
            &masternode_registration(collateral),
            TransactionContext::InChainLockedBlock(BlockInfo::new(
                101,
                dashcore::BlockHash::all_zeros(),
                1_700_000_000,
            )),
            true,
            true,
        )
        .await;
    }

    let (signer, provider) = test_signer_and_provider();
    let broadcaster = Arc::new(RecordingBroadcaster {
        sent: Mutex::new(Vec::new()),
    });
    let real = wallet.identity();
    let iw = IdentityWallet {
        core: Arc::new(core_with_shared(&real.core, Arc::clone(&broadcaster))),
        asset_locks: Arc::clone(&real.asset_locks),
        persister: real.persister.clone(),
        operations: Arc::clone(&real.operations),
    };

    let err = iw
        .dashpay()
        .send_payment(&owner_id, &contact_id, 6 * DASH, None, &signer, &provider)
        .await
        .unwrap_err();
    assert_matches!(&err, PlatformWalletError::TransactionBuild(reason)
            if reason.to_lowercase().contains("insufficient"));

    iw.dashpay()
        .send_payment(&owner_id, &contact_id, DASH, None, &signer, &provider)
        .await
        .unwrap();
    let sent = broadcaster.sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    let inputs: Vec<_> = sent[0]
        .input
        .iter()
        .map(|input| input.previous_output)
        .collect();
    assert_eq!(inputs, vec![spare]);
}

/// How a stored payment to the contact is known to the wallet.
#[derive(Clone, Copy, PartialEq)]
enum StoredAs {
    /// A payment this wallet sent, with its payment entry.
    Sent,
    /// A payment this wallet sent, without a payment entry: the send was cut off.
    SentWithoutEntry,
}

impl FundedSender {
    async fn edit_contact_account<T>(
        &self,
        edit: impl FnOnce(&mut ManagedCoreFundsAccount) -> T,
    ) -> T {
        let mut wm = self.wallet.identity().core.wallet_manager.write().await;
        edit(
            wm.info_mut(&self.wallet_id)
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .get_mut(&account_key(self.owner_id, self.contact_id))
                .unwrap(),
        )
    }

    /// Take the next `count` addresses of the contact, as sends that were cut off do.
    async fn take_addresses(&self, count: u32, reserve: bool) {
        let mut state = self.wallet.identity().core.ledger().write().await.unwrap();
        let (xpub, account) =
            contact_external_account(&mut state, &self.owner_id, &self.contact_id).unwrap();
        for _ in 0..count {
            let address = account.next_address(Some(&xpub)).unwrap();
            assert!(if reserve {
                reserve_address(account, &address)
            } else {
                account.mark_address_used(&address)
            });
        }
    }

    async fn contact_address(&self, index: u32) -> dashcore::Address {
        external_address_at(
            self.wallet.identity(),
            self.wallet_id,
            self.owner_id,
            self.contact_id,
            index,
        )
        .await
    }

    /// A payment at `index` whose record only the host's store still has.
    async fn store_payment(&self, index: u32, height: u32, stored_as: StoredAs) {
        let record = tx_record_with_outputs(
            TransactionContext::InChainLockedBlock(BlockInfo::new(
                height,
                BlockHash::all_zeros(),
                0,
            )),
            vec![(self.contact_address(index).await, 30_000, OutputRole::Sent)],
        );
        if stored_as == StoredAs::Sent {
            let mut wm = self.wallet.identity().core.wallet_manager.write().await;
            wm.info_mut(&self.wallet_id)
                .identity_manager
                .managed_identity_mut(&self.owner_id)
                .unwrap()
                .record_dashpay_payment(
                    record.txid.to_string(),
                    PaymentEntry::new_sent(self.contact_id, 30_000, None),
                    &fixtures::writer(self.wallet_id, &self.persister),
                )
                .unwrap();
        }
        self.persister
            .core_records
            .lock()
            .unwrap()
            .insert(record.txid, record);
    }

    /// The index each way of paying the contact picks, leaving the pool as it was.
    async fn next_indices(&self) -> Vec<u32> {
        let iw = self.wallet.identity();
        let before = self.edit_contact_account(|account| account.clone()).await;
        let restore = |account: &mut ManagedCoreFundsAccount| {
            *account = before.clone();
        };
        let accepting = core_with(self.wallet.core(), AcceptingBroadcaster);
        let prepared = next_send_address(iw, &accepting, self.owner_id, self.contact_id).await;
        self.edit_contact_account(restore).await;
        let payout = iw
            .dashpay()
            .reserve_payment_address(&self.owner_id, &self.contact_id, &self.provider)
            .await
            .unwrap();
        self.edit_contact_account(restore).await;

        let broadcaster = Arc::new(RecordingBroadcaster {
            sent: Mutex::new(Vec::new()),
        });
        let sending = IdentityWallet {
            core: Arc::new(core_with_shared(&iw.core, Arc::clone(&broadcaster))),
            asset_locks: Arc::clone(&iw.asset_locks),
            persister: iw.persister.clone(),
            operations: Arc::clone(&iw.operations),
        };
        sending
            .dashpay()
            .send_payment(
                &self.owner_id,
                &self.contact_id,
                50_000,
                None,
                &self.signer,
                &self.provider,
            )
            .await
            .unwrap();
        let sent = payment_script(&broadcaster.sent.lock().unwrap()[0], 50_000);
        self.edit_contact_account(|account| {
            [prepared.script_pubkey(), payout.script_pubkey(), sent]
                .iter()
                .map(|script| {
                    account.managed_account_type().address_pools()[0]
                        .addresses()
                        .values()
                        .find(|info| info.address.script_pubkey() == *script)
                        .unwrap()
                        .index
                })
                .collect()
        })
        .await
    }
}

/// The broadcaster stub leaves no record of the transaction, as a send cut off before it reached
/// the SPV client does.
#[tokio::test]
async fn should_pay_inside_the_contacts_window_after_ten_sends_that_never_arrived() {
    let sender = FundedSender::new(0xD1).await;
    let failing = with_identity_broadcaster(sender.wallet.identity(), MaybeSentBroadcaster);
    for coin in 0..10 {
        fund_bip44_account_0(&sender.manager, sender.wallet_id, coin, 120_000).await;
        let error = failing
            .dashpay()
            .send_payment(
                &sender.owner_id,
                &sender.contact_id,
                50_000,
                None,
                &sender.signer,
                &sender.provider,
            )
            .await
            .unwrap_err();
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    }
    assert_eq!(sender.used_indices().await, (0..10).collect::<Vec<_>>());

    assert_eq!(sender.next_indices().await, vec![0, 0, 0]);
}

#[tokio::test]
async fn should_pay_inside_the_contacts_window_after_ten_payouts_that_never_arrived() {
    let sender = FundedSender::new(0xD8).await;
    for _ in 0..10 {
        sender
            .wallet
            .identity()
            .dashpay()
            .reserve_payment_address(&sender.owner_id, &sender.contact_id, &sender.provider)
            .await
            .unwrap();
    }

    assert_eq!(sender.next_indices().await, vec![0, 0, 0]);
}

/// The testnet case of 2026-12-25: the contact was paid at 0 and, unseen, at 11, and the store had
/// lost the rows between them.
#[tokio::test]
async fn should_return_to_the_contacts_window_after_a_payment_the_contact_missed() {
    let sender = FundedSender::new(0xD2).await;
    sender.take_addresses(12, false).await;
    sender.store_payment(0, 100, StoredAs::Sent).await;
    sender.store_payment(11, 200, StoredAs::Sent).await;

    assert_eq!(sender.next_indices().await, vec![1, 1, 1]);
}

#[tokio::test]
async fn should_keep_rotating_when_stored_records_show_the_contact_was_paid() {
    let sender = FundedSender::new(0xD3).await;
    sender.take_addresses(25, false).await;
    for index in 0..25 {
        sender
            .store_payment(index, 100 + index, StoredAs::Sent)
            .await;
    }

    assert_eq!(sender.next_indices().await, vec![25, 25, 25]);
}

#[tokio::test]
async fn should_keep_rotating_after_payments_that_have_no_payment_entry() {
    let sender = FundedSender::new(0xD4).await;
    *sender.persister.lists_core_records.lock().unwrap() = true;
    sender.take_addresses(12, false).await;
    for index in 0..12 {
        sender
            .store_payment(index, 100 + index, StoredAs::SentWithoutEntry)
            .await;
    }

    assert_eq!(sender.next_indices().await, vec![12, 12, 12]);
}

/// The host has the records but neither a payment entry nor a transaction list leads to them, as
/// on Android after a restart.
#[tokio::test]
async fn should_stay_inside_the_contacts_window_when_records_cannot_be_found() {
    let sender = FundedSender::new(0xD9).await;
    sender.take_addresses(12, false).await;
    for index in 0..12 {
        sender
            .store_payment(index, 100 + index, StoredAs::SentWithoutEntry)
            .await;
    }

    assert_eq!(sender.next_indices().await, vec![0, 0, 0]);
}

/// Ten payments are on their way and none is in a block, so nothing shows yet that the contact
/// watches an eleventh address.
#[tokio::test]
async fn should_pay_the_last_watched_address_again_until_a_block_takes_the_earlier_payments() {
    let sender = FundedSender::new(0xDA).await;
    let iw = sender.wallet.identity();
    for coin in 0..2 {
        fund_bip44_account_0(&sender.manager, sender.wallet_id, coin, 120_000).await;
    }
    sender.take_addresses(10, false).await;
    for index in 0..10 {
        let address = sender.contact_address(index).await;
        plant_resident_contact_payment(
            iw,
            sender.wallet_id,
            sender.owner_id,
            sender.contact_id,
            &address,
        )
        .await;
    }
    assert_eq!(sender.next_indices().await, vec![9, 9, 9]);

    let set_context = |context: TransactionContext| {
        sender.edit_contact_account(move |account| {
            for record in account.transactions_mut().values_mut() {
                record.context = context.clone();
            }
        })
    };
    set_context(TransactionContext::InstantSend(InstantLock::default())).await;
    assert_eq!(sender.next_indices().await, vec![9, 9, 9]);

    let block = BlockInfo::new(100, BlockHash::all_zeros(), 0);
    set_context(TransactionContext::InBlock(block)).await;
    assert_eq!(sender.next_indices().await, vec![10, 10, 10]);
}

/// An older version paid 0 to 19 in one block, so every address the contact is known to watch has
/// a mined payment and waiting changes nothing.
#[tokio::test]
async fn should_find_a_way_on_when_every_watched_address_has_a_mined_payment() {
    let sender = FundedSender::new(0xDB).await;
    fund_bip44_account_0(&sender.manager, sender.wallet_id, 0, 120_000).await;
    sender.take_addresses(20, false).await;
    for index in 0..20 {
        sender.store_payment(index, 100, StoredAs::Sent).await;
    }
    assert_eq!(sender.next_indices().await, vec![19, 19, 19]);

    sender.store_payment(19, 101, StoredAs::Sent).await;
    assert_eq!(sender.next_indices().await, vec![20, 20, 20]);
}

#[tokio::test]
async fn should_leave_a_reused_address_used_when_nothing_was_sent() {
    let sender = FundedSender::new(0xDC).await;
    let iw = sender.wallet.identity();
    sender.take_addresses(10, false).await;
    let used: Vec<u32> = (0..10).collect();
    let rejecting = core_with(sender.wallet.core(), RejectingBroadcaster);

    let abandoned = sender.prepare(&rejecting, 50_000).await.unwrap();
    assert_eq!(sender.used_indices().await, used);
    iw.dashpay().abandon_prepared_payment(abandoned).await;
    let rejected = sender.prepare(&rejecting, 50_000).await.unwrap();
    iw.dashpay()
        .send_prepared_payment(rejected)
        .await
        .unwrap_err();
    assert_eq!(sender.used_indices().await, used);

    for amount in [50_000, 10_000_000] {
        with_rejecting_broadcaster(iw)
            .dashpay()
            .send_payment(
                &sender.owner_id,
                &sender.contact_id,
                amount,
                None,
                &sender.signer,
                &sender.provider,
            )
            .await
            .unwrap_err();
        assert_eq!(sender.used_indices().await, used);
    }
}

#[tokio::test]
async fn should_refuse_a_prepared_payment_whose_reused_address_was_paid_meanwhile() {
    let sender = FundedSender::new(0xDD).await;
    let iw = sender.wallet.identity();
    let core = core_with(sender.wallet.core(), AcceptingBroadcaster);
    sender.take_addresses(10, false).await;
    let paid_index_0 = sender.contact_address(0).await;

    let sent = sender.prepare(&core, 50_000).await.unwrap();
    assert_eq!(
        payment_script(sent.transaction(), 50_000),
        paid_index_0.script_pubkey()
    );
    iw.dashpay().send_prepared_payment(sent).await.unwrap();

    fund_bip44_account_0(&sender.manager, sender.wallet_id, 0xDE, 120_000).await;
    let late = sender.prepare(&core, 50_000).await.unwrap();
    plant_resident_contact_payment(
        iw,
        sender.wallet_id,
        sender.owner_id,
        sender.contact_id,
        &paid_index_0,
    )
    .await;
    let error = iw.dashpay().send_prepared_payment(late).await.unwrap_err();
    assert_matches!(error, PlatformWalletError::PreparedPaymentAddressTaken(_));
    assert_eq!(sender.next_indices().await, vec![1, 1, 1]);
}

#[tokio::test]
async fn should_not_count_a_failed_payment_as_one_the_contact_saw() {
    let sender = FundedSender::new(0xD5).await;
    *sender.persister.lists_core_records.lock().unwrap() = true;
    sender.take_addresses(11, false).await;
    sender.store_payment(5, 100, StoredAs::Sent).await;
    {
        let mut wm = sender.wallet.identity().core.wallet_manager.write().await;
        for entry in wm
            .info_mut(&sender.wallet_id)
            .identity_manager
            .managed_identity_mut(&sender.owner_id)
            .unwrap()
            .dashpay_payments_mut()
            .values_mut()
        {
            entry.status = PaymentStatus::Failed;
        }
    }

    assert_eq!(sender.next_indices().await, vec![0, 0, 0]);
}

#[tokio::test]
async fn should_refuse_before_signing_when_every_watched_address_is_in_a_running_send() {
    let sender = FundedSender::new(0xD6).await;
    sender.take_addresses(10, true).await;
    let iw = sender.wallet.identity();
    let accepting = core_with(sender.wallet.core(), AcceptingBroadcaster);
    let stores = sender.stored_snapshots();

    let prepared = sender.prepare(&accepting, 50_000).await.err().unwrap();
    let sent = with_accepting_broadcaster(iw)
        .dashpay()
        .send_payment(
            &sender.owner_id,
            &sender.contact_id,
            50_000,
            None,
            &sender.signer,
            &sender.provider,
        )
        .await
        .unwrap_err();
    let payout = iw
        .dashpay()
        .reserve_payment_address(&sender.owner_id, &sender.contact_id, &sender.provider)
        .await
        .unwrap_err();

    for error in [prepared, sent, payout] {
        assert_matches!(&error, PlatformWalletError::TransactionBuild(_));
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    }
    assert_eq!(sender.stored_snapshots(), stores);
}

#[tokio::test]
async fn should_pay_inside_the_contacts_window_when_only_a_high_row_was_restored() {
    let sender = FundedSender::new(0xD7).await;
    let account_type = AccountType::DashpayExternalAccount {
        index: ChildIndex::ZERO,
        user_identity_id: sender.owner_id.to_buffer(),
        friend_identity_id: sender.contact_id.to_buffer(),
    };
    sender.take_addresses(11, false).await;
    let row = sender
        .edit_contact_account(|account| {
            account.managed_account_type().address_pools()[0].addresses()[&10].clone()
        })
        .await;
    {
        let mut wm = sender.wallet.identity().core.wallet_manager.write().await;
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&sender.wallet_id).unwrap();
        let accounts = &mut info.core_wallet.accounts.dashpay_external_accounts;
        *accounts
            .get_mut(&account_key(sender.owner_id, sender.contact_id))
            .unwrap() = ManagedCoreFundsAccount::from_account(
            wallet.accounts.account_of_type(account_type).unwrap(),
        )
        .unwrap();
        let restored = restore_account_address_pools(
            wallet,
            &mut info.core_wallet,
            vec![AccountAddressPoolEntry {
                account_type,
                pool_type: AddressPoolType::Absent,
                addresses: vec![row],
            }],
        );
        assert_eq!(restored.routed, 1);
    }
    assert_eq!(sender.used_indices().await, (0..=10).collect::<Vec<_>>());

    assert_eq!(sender.next_indices().await, vec![0, 0, 0]);
}

/// A wallet whose memory still holds a sent payment as confirmed, writing through commits of its
/// own to a store that takes `txid` out with a fork.
async fn confirmed_payment_before_a_fork(
    txid: dashcore::Txid,
) -> (
    IdentityWallet,
    Identifier,
    Arc<WalletCommits>,
    Arc<GatedPersister<SharedRecordingPersister>>,
) {
    let (manager, _, wallet_id, owner, contact) = payment_pair().await;
    let store = Arc::new(GatedPersister::new(
        SharedRecordingPersister::new().following_forks(vec![txid]),
    ));
    let queue = CommitQueue::new(Arc::clone(&store) as Arc<dyn PlatformWalletPersistence>);
    let commits = queue.register(wallet_id);
    let mut identity = manager
        .registered_wallet(&wallet_id)
        .await
        .identity()
        .clone();
    identity.persister = WalletPersister::on(Arc::clone(&commits));
    {
        let mut wm = identity.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.add_owner(owner, wallet_id, &fixtures::writer(wallet_id, &store));
        let mut payment = PaymentEntry::new_sent(contact, 1, Some("rent".into()));
        payment.status = PaymentStatus::Confirmed;
        info.managed_mut(&owner)
            .dashpay_payments_mut()
            .insert(txid.to_string(), payment);
    }
    store.inner().clear_stored();
    (identity, owner, commits, store)
}

/// The status each stored round gave the payment `txid`.
fn stored_statuses(
    store: &GatedPersister<SharedRecordingPersister>,
    txid: dashcore::Txid,
) -> Vec<PaymentStatus> {
    store
        .inner()
        .stored_changesets()
        .into_iter()
        .filter_map(|round| round.dashpay_payments_overlay)
        .flat_map(BTreeMap::into_values)
        .map(|payments| payments[&txid.to_string()].status)
        .collect()
}

#[tokio::test]
async fn should_store_the_payment_history_again_as_the_wallet_holds_it() {
    let txid = dashcore::Txid::from_byte_array([7; 32]);
    let (identity, owner, _, store) = confirmed_payment_before_a_fork(txid).await;

    identity
        .dashpay()
        .store_payments_again(&owner)
        .await
        .unwrap();

    let rounds = store.inner().stored_changesets();
    let [round] = &rounds[..] else {
        panic!("one round, got {}", rounds.len());
    };
    let payment = &round.dashpay_payments_overlay.as_ref().unwrap()[&owner][&txid.to_string()];
    assert_eq!(payment.status, PaymentStatus::Confirmed);
    assert_eq!(payment.memo.as_deref(), Some("rent"));
    let identities = &round.identities.as_ref().unwrap().identities;
    assert!(identities.contains_key(&owner), "the host may lack its row");

    assert_matches!(
        identity
            .dashpay()
            .store_payments_again(&identifier(0xEE))
            .await,
        Err(PlatformWalletError::IdentityNotFound(_))
    );
}

/// The store has followed the fork and the wallet has not yet, so the wallet still reads the
/// payment as confirmed.
#[tokio::test]
async fn should_not_store_a_confirmation_again_that_a_fork_took_from_the_store() {
    let txid = dashcore::Txid::from_byte_array([7; 32]);
    let (identity, owner, commits, store) = confirmed_payment_before_a_fork(txid).await;
    commits
        .commit_or_owe_truncation(ChainTruncation::default())
        .unwrap();

    identity
        .dashpay()
        .store_payments_again(&owner)
        .await
        .unwrap();

    assert_eq!(stored_statuses(&store, txid), [PaymentStatus::Pending]);
}

/// The payments are read while the store is taking the fork, and written after it. The wallet
/// cannot follow the fork in between, which would end the commit queue's watch over them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_let_a_fork_come_between_reading_the_payments_and_storing_them() {
    let txid = dashcore::Txid::from_byte_array([7; 32]);
    let (identity, owner, commits, store) = confirmed_payment_before_a_fork(txid).await;
    let gate = store.gate();
    gate.close();
    let fork = tokio::task::spawn_blocking(move || {
        commits
            .commit_or_owe_truncation(ChainTruncation::default())
            .unwrap()
    });
    let held = gate.clone();
    tokio::task::spawn_blocking(move || held.wait_for_held(1))
        .await
        .unwrap();

    let manager = Arc::clone(&identity.core.wallet_manager);
    let refresh =
        tokio::spawn(async move { identity.dashpay().store_payments_again(&owner).await });
    let wallet_is_held = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while manager.try_write().is_ok() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        // Still held once the read is long done.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        manager.try_write().is_err()
    })
    .await;
    gate.open();

    assert_eq!(wallet_is_held, Ok(true), "the wallet can follow in between");
    fork.await.unwrap();
    refresh.await.unwrap().unwrap();
    assert_eq!(stored_statuses(&store, txid), [PaymentStatus::Pending]);
}

mod sent_entry_tests;
