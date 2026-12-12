//! Receiver-side payment persistence tests.
//!
//! These pin the three pieces that make incoming DashPay payments
//! survive across app relaunches (without them, a recipient's received
//! payments show "Payments (0)"):
//!
//! 1. `register_contact_account` must PERSIST the account
//!    registration, so the `DashpayReceivingFunds` account is
//!    rebuilt at next load and its persisted UTXOs route instead
//!    of being dropped (`dropped_no_account`).
//! 2. `reconcile_incoming_payments` must derive missing
//!    `Received` PaymentEntries from the receival accounts' UTXO
//!    sets (recovers history after restore and any missed live
//!    events).
//! 3. Reconcile must be idempotent and never clobber an existing
//!    entry for the same txid.

use crate::test_support::noop_persistence;
use crate::test_support::NoopTestEventHandler as NoopEventHandler;
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use dpp::identity::v0::IdentityV0;
use dpp::identity::Identity;
use dpp::prelude::Identifier;
use key_wallet::account::account_collection::DashpayAccountKey;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;

use super::super::contact_requests::{ingest_sent_sweep, tear_down_stale_external_accounts};
use crate::broadcaster::{SpvBroadcaster, TransactionBroadcaster};
use crate::changeset::core_bridge::sent_payment_verdicts;
use crate::changeset::{
    ClientStartState, DurableCursor, PersistenceError, PersistenceErrorKind,
    PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::error::PlatformWalletError;
use crate::events::PlatformEventHandler;
use crate::wallet::identity::{ContactRequest, EstablishedContact, IdentityWallet};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;
use crate::{CoreWallet, PlatformWalletManager};
use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;

const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon about";

/// Persister that records every store round so tests can assert on
/// exactly what would reach the host (SwiftData) for a given flow.
#[derive(Default)]
struct RecordingPersister {
    stores: Mutex<Vec<(WalletId, PlatformWalletChangeSet)>>,
    /// When set, every `store` fails transiently (and is not recorded).
    fail_stores: Mutex<bool>,
    /// When set, every `store` is refused permanently (a `Fatal`
    /// failure, not recorded); each refused attempt is counted.
    refuse_stores: Mutex<bool>,
    refused_attempts: std::sync::atomic::AtomicUsize,
    /// When set, the next `store` panics — a backend that dies mid-write.
    panic_next_store: Mutex<bool>,
    /// When set, `store` only buffers and the backend commits at `flush`
    /// (`store_commits_inline()` false).
    buffered: Mutex<bool>,
    /// When set, every `flush` fails.
    fail_flushes: Mutex<bool>,
    /// When set, the backend does not attest `ATOMIC_CHANGESETS`.
    non_atomic: Mutex<bool>,
    /// When set, the backend does not attest `ACCOUNT_ADDRESS_POOLS`: it
    /// has no account writer (or only a no-op one).
    no_account_writer: Mutex<bool>,
    /// When set, a round carrying both a cursor and a backfill record
    /// keeps the record and then fails on the cursor — the partial write
    /// a non-atomic backend is allowed to leave.
    partial_rounds: Mutex<bool>,
    /// When set, a round carrying an account registration rejects the
    /// account and pool but keeps the round's contact rows, then fails —
    /// what `FFIPersister` does on a host without atomic rounds, which
    /// carries on to later callbacks after one fails.
    reject_account_rounds: Mutex<bool>,
    /// When set, the next round carrying an account registration raises
    /// `gate_entered` and then blocks until the sender side is used or
    /// dropped — a slow backend held mid-write.
    account_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    gate_entered: std::sync::atomic::AtomicBool,
    /// How many flushes the wallet asked for.
    flushes: std::sync::atomic::AtomicUsize,
    /// When set, every round recording a DashPay payment fails
    /// transiently (and is not recorded).
    fail_payment_records: Mutex<bool>,
    /// Once set, the next flush is overtaken: a flush through this
    /// persister, as one from another thread would, takes what was
    /// buffered before it writes, and fails; the overtaken flush then
    /// succeeds over nothing.
    overtaken_by: Mutex<Option<WalletPersister>>,
    /// Whether the overtaking flush fails transiently, putting back what
    /// it took, or for good, dropping it.
    overtaking_puts_back: std::sync::atomic::AtomicBool,
    /// While set, a flush is the overtaking one, and fails.
    overtaking: std::sync::atomic::AtomicBool,
}

impl PlatformWalletPersistence for RecordingPersister {
    fn store_commits_inline(&self) -> bool {
        !*self.buffered.lock().unwrap()
    }

    fn stores_dashpay_backfill(&self) -> bool {
        true
    }

    fn persistence_capabilities(&self) -> crate::changeset::PersistenceCapabilities {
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
                crate::changeset::PersistenceErrorKind::Transient,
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

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.flushes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // Taken in its own statement: the flush below comes back here.
        let overtaking = self.overtaken_by.lock().unwrap().take();
        let puts_back = self
            .overtaking_puts_back
            .load(std::sync::atomic::Ordering::SeqCst);
        if let Some(persister) = overtaking {
            self.overtaking
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let overtook = persister.flush();
            self.overtaking
                .store(false, std::sync::atomic::Ordering::SeqCst);
            assert!(overtook.is_err_and(|error| error.is_transient() == puts_back));
            return Ok(());
        }
        if self.overtaking.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(if puts_back {
                PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Transient,
                    "the disk is busy",
                )
            } else {
                PersistenceError::backend("the database is corrupt")
            });
        }
        if *self.fail_flushes.lock().unwrap() {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Transient,
                "injected flush failure",
            ));
        }
        Ok(())
    }

    noop_persistence!(load);
}

/// Persister that answers `get_core_tx_record` from a configurable
/// in-memory map, so a test can stage the persisted core transaction
/// state the sent-payment reconcile reads. `store`/`flush` are no-ops
/// (unless a store-failure budget is armed); `load` returns the
/// default state.
#[derive(Default)]
struct RecordStorePersister {
    records: Mutex<
        std::collections::BTreeMap<
            dashcore::Txid,
            key_wallet::managed_account::transaction_record::TransactionRecord,
        >,
    >,
    /// `Some(kind)` fails every `get_core_tx_record` with that class.
    read_error_kind: Mutex<Option<PersistenceErrorKind>>,
    /// Txids whose `get_core_tx_record` fails permanently while the rest
    /// of the table stays readable — a single corrupt row.
    permanently_unreadable: Mutex<std::collections::BTreeSet<dashcore::Txid>>,
    /// Txids the enumeration lists but `get_core_tx_record` answers
    /// `Ok(None)` for — the FFI shape for "row exists, record not
    /// available yet" (missing bytes, undecodable, pending InstantSend).
    listed_but_unavailable: Mutex<std::collections::BTreeSet<dashcore::Txid>>,
    /// Txids the enumeration reports as NOT wallet-funded
    /// (`spends_wallet_input == false`).
    not_wallet_funded: Mutex<std::collections::BTreeSet<dashcore::Txid>>,
    /// `Some(n)` lets the next `n` `store` calls succeed and fails every
    /// later one until the budget is disarmed (`None` = always succeed).
    allow_stores_then_fail: Mutex<Option<usize>>,
    fail_flush: Mutex<bool>,
    /// `true` makes the enumeration answer `Ok(None)` — the shape of a
    /// backend that never wired wallet-scoped tx enumeration (Android).
    enumeration_unsupported: Mutex<bool>,
    list_wallet_core_txids_calls: Mutex<usize>,
    get_core_tx_record_calls: Mutex<usize>,
}

impl PlatformWalletPersistence for RecordStorePersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        let mut budget = self.allow_stores_then_fail.lock().unwrap();
        match budget.as_mut() {
            Some(0) => Err(PersistenceError::backend("injected store failure")),
            Some(remaining) => {
                *remaining -= 1;
                Ok(())
            }
            None => Ok(()),
        }
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        if *self.fail_flush.lock().unwrap() {
            Err(PersistenceError::backend("injected flush failure"))
        } else {
            Ok(())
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
        let listed: std::collections::BTreeSet<dashcore::Txid> = self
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

/// Seed-backed [`key_wallet::signer::Signer`] for the send-path tests.
/// Derives every key from the test seed, so it is a faithful stand-in for
/// the Keychain signer — but the send-payment tests fail before any input
/// is signed (no external account / no spendable UTXOs), so in practice
/// only the type bound matters here.
struct SeedSigner {
    wallet: key_wallet::wallet::Wallet,
}

impl SeedSigner {
    fn new(seed: [u8; 64], network: Network) -> Self {
        Self {
            wallet: key_wallet::wallet::Wallet::from_seed_bytes(
                seed,
                network,
                WalletAccountCreationOptions::None,
            )
            .unwrap(),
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
        path: &key_wallet::bip32::DerivationPath,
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
        let pk = xprv.private_key.public_key();
        Ok((sig, pk))
    }

    async fn public_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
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
    async fn extended_public_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<key_wallet::bip32::ExtendedPubKey, String> {
        self.wallet
            .derive_extended_public_key(path)
            .map_err(|e| e.to_string())
    }
}

/// Build a testnet wallet backed by an arbitrary persister `P`, for
/// flows that need a persister beyond [`RecordingPersister`] (e.g. the
/// sent-payment reconcile, which reads `get_core_tx_record`).
async fn make_wallet_with<P: PlatformWalletPersistence + 'static>(
    persister: Arc<P>,
) -> (Arc<PlatformWalletManager<P>>, WalletId) {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        handler,
    ));
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    let seed = mnemonic.to_seed("");
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    let wallet_id = wallet.wallet_id();
    // Wallet stays external-signable (no resident seed) — the production
    // posture: signing runs through the host signer, never a grafted seed.
    // Tests that need private-key ops derive via a Wallet-from-seed helper
    // (test_receiving_xpub) or a SeedCryptoProvider from the same mnemonic.
    (manager, wallet_id)
}

async fn make_wallet() -> (
    Arc<PlatformWalletManager<RecordingPersister>>,
    Arc<RecordingPersister>,
    WalletId,
) {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let persister = Arc::new(RecordingPersister::default());
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        handler,
    ));
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    let seed = mnemonic.to_seed("");
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    let wallet_id = wallet.wallet_id();
    // Wallet stays external-signable (no resident seed) — the production
    // posture: signing runs through the host signer, never a grafted seed.
    // Tests that need private-key ops derive via a Wallet-from-seed helper
    // (test_receiving_xpub) or a SeedCryptoProvider from the same mnemonic.
    (manager, persister, wallet_id)
}

/// Like [`make_wallet`], leaving the wallet external-signable
/// (`has_seed() == false`) — the watch-only / seedless state the
/// unattended sync sweep can hit before a Keychain unlock.
async fn make_watch_only_wallet() -> (
    Arc<PlatformWalletManager<RecordingPersister>>,
    Arc<RecordingPersister>,
    WalletId,
) {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let persister = Arc::new(RecordingPersister::default());
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        handler,
    ));
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    let seed = mnemonic.to_seed("");
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    let wallet_id = wallet.wallet_id();
    // Intentionally seedless: creation downgrades to external-signable, so
    // the wallet has no resident key material.
    (manager, persister, wallet_id)
}

/// The DashPay receiving (friendship) xpub for `(owner, contact)` at account
/// 0, derived from `TEST_MNEMONIC` via a standalone `Wallet` — the same xpub
/// the Keychain signer produces in production. Lets seedless-wallet tests
/// supply `register_contact_account`'s now-mandatory xpub without a resident
/// wallet.
fn test_receiving_xpub(
    owner: &Identifier,
    contact: &Identifier,
) -> key_wallet::bip32::ExtendedPubKey {
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let wallet = key_wallet::wallet::Wallet::from_seed_bytes(
        *seed,
        Network::Testnet,
        WalletAccountCreationOptions::None,
    )
    .unwrap();
    crate::wallet::identity::crypto::dip14::derive_contact_xpub(
        &wallet,
        Network::Testnet,
        0,
        owner,
        contact,
    )
    .unwrap()
    .xpub
}

/// An identity carrying exactly one key, for the validation paths that
/// turn on a key's type or purpose rather than its presence.
fn identity_with_key(
    id_bytes: [u8; 32],
    key_id: u32,
    key_type: dpp::identity::KeyType,
    purpose: dpp::identity::Purpose,
) -> Identity {
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{IdentityPublicKey, SecurityLevel};
    let data = EcdsaSecretKey::from_bytes(&[0x37u8; 32])
        .unwrap()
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

fn bare_identity(id_bytes: [u8; 32]) -> Identity {
    Identity::V0(IdentityV0 {
        id: Identifier::from(id_bytes),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    })
}

/// Insert a fake UTXO into the (owner, contact) receival account,
/// paying `value_duffs` to the account's first pool address, and
/// return the txid hex string used.
async fn plant_receival_utxo(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
    owner: Identifier,
    contact: Identifier,
    txid_byte: u8,
    value_duffs: u64,
) -> String {
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let mut wm = iw.core.wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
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
        .unwrap();
    let address_info = {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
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
    use key_wallet::account::AccountType;
    use key_wallet::managed_account::ManagedCoreFundsAccount;

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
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

    let key = DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: owner.to_buffer(),
        friend_identity_id: contact.to_buffer(),
    };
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
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let wm = iw.core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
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
    context: key_wallet::transaction_checking::TransactionContext,
    outputs: Vec<(
        dashcore::Address,
        u64,
        key_wallet::managed_account::transaction_record::OutputRole,
    )>,
) -> key_wallet::managed_account::transaction_record::TransactionRecord {
    use dashcore::{OutPoint, Transaction, TxIn, TxOut, Txid};
    use key_wallet::account::{AccountType, StandardAccountType};
    use key_wallet::managed_account::transaction_record::{
        OutputDetail, TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::TransactionType;

    let tx = Transaction {
        version: 2,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: OutPoint::new(Txid::from([0x91; 32]), 0),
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

#[tokio::test]
async fn should_backfill_sent_only_contact_after_historical_scan() {
    use crate::wallet::identity::ContactRequest;
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .add_sent_contact_request(
                ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 200, 0),
                &p,
            )
            .unwrap();
        info.core_wallet.update_synced_height(1000);
    }
    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .expect("register receiving account after historical scan");
    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    iw.dashpay().reconcile_dashpay_rescan().await.unwrap();
    let wm = iw.core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    assert!(info
        .identity_manager
        .managed_identity(&owner)
        .expect("owner")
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
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    {
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let iw = wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                bare_identity(owner.to_buffer()),
                0,
                wallet_id,
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .apply_sent_contact_request(ContactRequest::new(
                owner,
                contact,
                0,
                0,
                0,
                vec![0u8; 96],
                100,
                0,
            ));
        info.core_wallet.update_synced_height(1_000);
    }

    persister.stores.lock().unwrap().clear();

    {
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        wallet
            .identity()
            .dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .unwrap();
    }

    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    manager
        .get_wallet(&wallet_id)
        .await
        .unwrap()
        .identity()
        .dashpay()
        .reconcile_dashpay_rescan()
        .await
        .unwrap();
    {
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let wm = wallet.identity().core.wallet_manager.read().await;
        assert_eq!(
            wm.get_wallet_info(&wallet_id)
                .expect("info")
                .account_generation(),
            2
        );
        assert_eq!(
            wm.get_wallet_info(&wallet_id)
                .expect("info")
                .synced_height(),
            100
        );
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

    // Re-registering must be a no-op (no duplicate persistence round).
    persister.stores.lock().unwrap().clear();
    set_synced_height(&manager, wallet_id, 800).await;
    {
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        wallet
            .identity()
            .dashpay()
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
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let wm = wallet.identity().core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    assert_eq!(info.account_generation(), 2);
    assert_eq!(info.synced_height(), 800);
}

#[tokio::test]
async fn should_preserve_deeper_scan_and_fall_back_when_request_checkpoint_unknown() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let pending = Identifier::from([0xB1; 32]);
    let unknown = Identifier::from([0xB2; 32]);
    let rotated = Identifier::from([0xB3; 32]);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                bare_identity(owner.to_buffer()),
                0,
                wallet_id,
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .apply_sent_contact_request(ContactRequest::new(
                owner,
                pending,
                0,
                0,
                0,
                vec![0; 96],
                200,
                0,
            ));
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
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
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
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    {
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let iw = wallet.identity();
        iw.dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .unwrap();
        // The owner identity must be managed for the entry to land.
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                bare_identity([0xAA; 32]),
                0,
                wallet_id,
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
    }

    let txid = plant_receival_utxo(&manager, wallet_id, owner, contact, 0x07, 1_000_000).await;

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();

    let recorded = iw.dashpay().reconcile_incoming_payments().await.unwrap();
    assert_eq!(recorded, 1);

    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let managed = info.identity_manager.managed_identity(&owner).unwrap();
        let entry = managed
            .dashpay()
            .payments
            .get(&txid)
            .expect("Received entry recorded under the UTXO's txid");
        assert_eq!(entry.counterparty_id, contact);
        assert_eq!(entry.amount_duffs, 1_000_000);
        assert_eq!(
            entry.direction,
            super::super::super::types::dashpay::payment::PaymentDirection::Received
        );
    }

    // Idempotency: a second pass records nothing new.
    let recorded_again = iw.dashpay().reconcile_incoming_payments().await.unwrap();
    assert_eq!(recorded_again, 0);
}

#[tokio::test]
async fn reconcile_does_not_clobber_existing_entry_for_same_txid() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    {
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let iw = wallet.identity();
        iw.dashpay()
            .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
            .await
            .unwrap();
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                bare_identity([0xAA; 32]),
                0,
                wallet_id,
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
    }

    let txid = plant_receival_utxo(&manager, wallet_id, owner, contact, 0x09, 500_000).await;

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();

    // Pre-record an entry under the same txid.
    let preexisting = crate::wallet::identity::types::dashpay::payment::PaymentEntry::new_sent(
        contact, 123, None,
    );
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        let managed = info.identity_manager.managed_identity_mut(&owner).unwrap();
        managed
            .record_dashpay_payment(
                txid.clone(),
                preexisting.clone(),
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
    }

    let recorded = iw.dashpay().reconcile_incoming_payments().await.unwrap();
    assert_eq!(recorded, 0);

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    let managed = info.identity_manager.managed_identity(&owner).unwrap();
    assert_eq!(managed.dashpay().payments.get(&txid), Some(&preexisting));
}

#[tokio::test]
async fn record_received_payment_totals_dedups_by_txid() {
    use crate::wallet::identity::types::dashpay::payment::{PaymentDirection, PaymentEntry};

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let wp = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

    let existing_txid = "aa".repeat(32);
    let fresh_txid = "bb".repeat(32);

    let mut wm = iw.core.wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
    info.identity_manager
        .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &wp)
        .unwrap();

    // Pre-record a Sent entry under existing_txid (the both-identities-in-
    // one-wallet case that must survive an incoming total for the same tx).
    let preexisting = PaymentEntry::new_sent(contact, 123, None);
    info.identity_manager
        .managed_identity_mut(&owner)
        .unwrap()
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

    let managed = info.identity_manager.managed_identity(&owner).unwrap();
    assert_eq!(
        managed.dashpay().payments.get(&existing_txid),
        Some(&preexisting)
    );
    let fresh = managed.dashpay().payments.get(&fresh_txid).unwrap();
    assert_eq!(fresh.direction, PaymentDirection::Received);
    assert_eq!(fresh.amount_duffs, 700_000);
}

/// Persister that succeeds until `armed`, then fails every store —
/// lets a test build state normally, then prove a later user-initiated
/// write propagates a persist failure instead of swallowing it.
#[derive(Default)]
struct ToggleFailPersister {
    armed: std::sync::atomic::AtomicBool,
}

impl PlatformWalletPersistence for ToggleFailPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if self.armed.load(std::sync::atomic::Ordering::SeqCst) {
            Err(PersistenceError::backend("store armed to fail"))
        } else {
            Ok(())
        }
    }
    noop_persistence!(flush, load);
}

#[tokio::test]
async fn ignore_propagates_persist_failure() {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let persister = Arc::new(ToggleFailPersister::default());
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        handler,
    ));
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    let seed = mnemonic.to_seed("");
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    let wallet_id = wallet.wallet_id();

    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    // Setup (persister still succeeding): managed owner + an incoming
    // request to ignore.
    {
        let iw = wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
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
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .add_incoming_contact_request(incoming, &p)
            .unwrap();
    }

    // Arm the persister to fail, then ignore: must return Err, NOT Ok.
    persister
        .armed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let iw = wallet.identity();
    let result = iw.dashpay().ignore_contact_sender(&owner, &contact).await;
    std::assert_matches!(
        result,
        Err(PlatformWalletError::Persistence(_)),
        "ignore must propagate a persist failure (got {result:?}), \
         else the ignore is lost and the sender resurfaces"
    );
}

/// DIP-15 §12.6: when a contact's receival account is registered after SPV
#[tokio::test]
async fn rescan_lowers_synced_height_to_outgoing_request_height_then_is_idempotent() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    // An account on file that the record does not know (see
    // `forget_recorded_coverage`).
    forget_recorded_coverage(&manager, wallet_id, owner, contact).await;

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
        // Outgoing at 100 -> floor 100. The older incoming request (50)
        // exposes the contact's xpub, not ours, so it is ignored.
        let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], 50, 0);
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        // The DashPay sync's sent sweep has run this process.
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .mark_sent_sweep_completed();
        // Simulate a forward sync to height 1000.
        info.core_wallet.update_synced_height(1000);
    }

    assert_eq!(
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("rescan"),
        Some(100)
    );
    {
        let wm = iw.core.wallet_manager.read().await;
        assert_eq!(
            wm.get_wallet_info(&wallet_id)
                .unwrap()
                .core_wallet
                .synced_height(),
            100
        );
    }

    assert_eq!(
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("rescan 2"),
        None
    );
    {
        let wm = iw.core.wallet_manager.read().await;
        assert_eq!(
            wm.get_wallet_info(&wallet_id)
                .unwrap()
                .core_wallet
                .synced_height(),
            100
        );
    }
}

/// Add `owner` as a wallet identity and record `requests` for it (sent when
/// `owner` is the sender, incoming otherwise), via the apply path.
async fn seed_owner_requests(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    persister: &Arc<RecordingPersister>,
    wallet_id: WalletId,
    owner: Identifier,
    requests: Vec<ContactRequest>,
) {
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let mut wm = wallet.identity().core.wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
    if info.identity_manager.managed_identity(&owner).is_none() {
        let p = WalletPersister::new(wallet_id, Arc::clone(persister) as _);
        info.identity_manager
            .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
            .unwrap();
    }
    let managed = info.identity_manager.managed_identity_mut(&owner).unwrap();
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
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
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
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .expect("register sent-only receival account");

    // Model the relaunch: guard gone, scan restored at its high-water, and
    // the first DashPay sync's sent sweep completed.
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        let managed = info.identity_manager.managed_identity_mut(&owner).unwrap();
        managed.dashpay_rescan_triggered_mut().clear();
        managed.mark_sent_sweep_completed();
        info.core_wallet.update_synced_height(1_000);
    }
    assert_eq!(
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("restored sent-only rescan"),
        Some(100)
    );
    set_synced_height(&manager, wallet_id, 1_000).await;
    assert_eq!(
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("sent-only retry"),
        None
    );

    // The contact reciprocating with an OLDER request does not change what
    // our receiving account needs: only our outgoing request exposes it.
    {
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        let mut wm = iw.core.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .add_incoming_contact_request(
                ContactRequest::new(contact, owner, 0, 0, 0, vec![0; 96], 50, 0),
                &p,
            )
            .unwrap();
    }
    assert_eq!(
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("established reconcile"),
        None
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 1_000);
}

#[tokio::test]
async fn should_not_rewind_again_after_fresh_send_is_reconciled() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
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
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    iw.dashpay().reconcile_dashpay_rescan().await.unwrap();
    assert_eq!(synced_height(&manager, wallet_id).await, 100);

    // The completed sweep makes this a coverage check, not a deferral.
    set_synced_height(&manager, wallet_id, 500).await;
    assert_eq!(
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile after send"),
        None
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 500);
}

#[tokio::test]
async fn should_defer_rescan_until_sent_sweep_completes_then_rewind_to_earliest_height() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    let older = ContactRequest::new(owner, contact, 0, 0, 100, vec![0; 96], 100, 1);
    let newer = ContactRequest::new(owner, contact, 0, 0, 101, vec![0; 96], 500, 2);
    establish_receival_contact_unswept(&manager, &persister, wallet_id, owner, contact, 500, 500)
        .await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let guarded = || async {
        let wm = iw.core.wallet_manager.read().await;
        wm.get_wallet_info(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
            .dashpay()
            .rescan_triggered
            .contains(&contact)
    };

    assert_eq!(
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile before sweep"),
        None
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 1_000);
    assert!(!guarded().await);

    {
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        let mut wm = iw.core.wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap();
        assert!(ingest_sent_sweep(
            managed,
            &p,
            owner,
            vec![older, newer],
            true
        ));
    }

    assert_eq!(
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile after sweep"),
        Some(100)
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 100);
    assert!(guarded().await);
}

#[tokio::test]
async fn should_not_rewind_again_when_established_contact_is_replayed_after_reconcile() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0; 96], 100, 0);
    let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0; 96], 100, 0);
    seed_owner_requests(
        &manager,
        &persister,
        wallet_id,
        owner,
        vec![outgoing.clone(), incoming.clone()],
    )
    .await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    wallet
        .identity()
        .dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    wallet
        .identity()
        .dashpay()
        .reconcile_dashpay_rescan()
        .await
        .unwrap();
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
        .expect("replay persisted established contact");

    // The completed sweep makes this a coverage check, not a deferral.
    set_synced_height(&manager, wallet_id, 500).await;
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile after replay"),
        None
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 500);
}

#[tokio::test]
async fn should_ignore_contact_request_in_receiving_checkpoint() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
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
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    iw.dashpay().reconcile_dashpay_rescan().await.unwrap();
    assert_eq!(synced_height(&manager, wallet_id).await, 200);

    // Establish, let the scan advance, then have the contact re-key.
    set_synced_height(&manager, wallet_id, 1_000).await;
    {
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        let mut wm = iw.core.wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap();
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
    // Complete the sent sweep so reconcile cannot defer: only the guard may
    // keep the contact's rotation from forcing a rewind.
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

/// Register a receival account for `(owner, contact)` and insert an
/// established contact whose requests sit at `out_height`/`in_height`. The owner managed
/// identity is added on first use. The rescan guard is left clear, modelling
/// an account restored after a relaunch (the guard is in-memory only), so
/// the reconcile under test decides the rewind.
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

/// Mark `owner`'s sent-request sweep as completed this process, as a
/// successful DashPay sync would, so reconcile stops deferring its contacts.
async fn mark_sent_sweep_completed(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
    owner: Identifier,
) {
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let mut wm = wallet.identity().core.wallet_manager.write().await;
    wm.get_wallet_info_mut(&wallet_id)
        .unwrap()
        .identity_manager
        .managed_identity_mut(&owner)
        .unwrap()
        .mark_sent_sweep_completed();
}

/// [`establish_receival_contact`] without a completed sent sweep.
async fn establish_receival_contact_unswept(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    persister: &Arc<RecordingPersister>,
    wallet_id: WalletId,
    owner: Identifier,
    contact: Identifier,
    out_height: u32,
    in_height: u32,
) {
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(persister) as _);
    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    let mut wm = iw.core.wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
    if info.identity_manager.managed_identity(&owner).is_none() {
        info.identity_manager
            .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
            .unwrap();
    }
    let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], out_height, 0);
    let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], in_height, 0);
    info.identity_manager
        .managed_identity_mut(&owner)
        .unwrap()
        .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
    // Registration records its own coverage now. These fixtures exercise
    // the reconcile's rewind path, which serves accounts persisted before
    // the record existed (and hosts that do not store it), so model that:
    // the account is on file, the record does not know it.
    info.dashpay_backfill
        .retain(|o, c, _| (o, c) != (&owner, &contact));
}

/// Drop `(owner, contact)` from the wallet's backfill record — the shape
/// of an account registered before the record existed, or by a host
/// that does not persist it — so the reconcile's own rewind path is what
/// a test exercises.
async fn forget_recorded_coverage(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
    owner: Identifier,
    contact: Identifier,
) {
    let mut wm = manager.wallet_manager.write().await;
    wm.get_wallet_info_mut(&wallet_id)
        .unwrap()
        .dashpay_backfill
        .retain(|o, c, _| (o, c) != (&owner, &contact));
}

/// Move the wallet's cursor to `height` the way a scan does: in memory,
/// and — as the event adapter would once it commits the advance — on the
/// host, recorded in the manager's durable-cursor map.
async fn set_synced_height(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
    height: u32,
) {
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    let mut durable = manager.durable_cursors.lock().await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let mut wm = wallet.identity().core.wallet_manager.write().await;
    wm.get_wallet_info_mut(&wallet_id)
        .unwrap()
        .core_wallet
        .update_synced_height(height);
    durable.insert(wallet_id, DurableCursor::at(height));
}

/// The wallet's [`RewindBarrier`](crate::changeset::core_bridge::RewindBarrier)
/// epoch: how many times its cursor was lowered in memory.
async fn rewind_epoch(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
) -> u64 {
    manager
        .wallet_manager
        .read()
        .await
        .get_wallet_info(&wallet_id)
        .unwrap()
        .rewind_barrier
        .epoch()
}

async fn synced_height(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
) -> u32 {
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let wm = wallet.identity().core.wallet_manager.read().await;
    wm.get_wallet_info(&wallet_id)
        .unwrap()
        .core_wallet
        .synced_height()
}

#[tokio::test]
async fn rescan_does_not_redundantly_rewind_a_forward_covered_contact() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    // Request checkpoint at 500, but we have only synced to 450 — below the
    // checkpoint, so a forward scan will cover it.
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 500, 500).await;
    set_synced_height(&manager, wallet_id, 450).await;

    let iw_wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        iw_wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("rescan"),
        None
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 450);

    // Forward sync climbs past the request checkpoint. The contact was marked,
    // so the next sweep must not re-lower to 500.
    set_synced_height(&manager, wallet_id, 600).await;
    assert_eq!(
        iw_wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("rescan 2"),
        None
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 600);
}

#[tokio::test]
async fn should_rewind_to_min_checkpoint_across_contacts_and_settle_drip_feed() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let c_a = Identifier::from([0xA1; 32]);
    let c_b = Identifier::from([0xB2; 32]);
    let c_c = Identifier::from([0xC3; 32]);

    // Two contacts present at once (request checkpoints 300 and 100); tip at 1000.
    establish_receival_contact(&manager, &persister, wallet_id, owner, c_a, 300, 300).await;
    establish_receival_contact(&manager, &persister, wallet_id, owner, c_b, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1000).await;

    let iw_wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        iw_wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("rescan"),
        Some(100)
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 100);

    // Both are marked -> a second pass is a no-op.
    assert_eq!(
        iw_wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("rescan 2"),
        None
    );

    // A later-discovered account needs only the additional range below
    // the current scan checkpoint. Registration leaves the cursor alone.
    establish_receival_contact(&manager, &persister, wallet_id, owner, c_c, 50, 50).await;
    assert_eq!(synced_height(&manager, wallet_id).await, 100);
    assert_eq!(
        iw_wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("rescan 3"),
        Some(50)
    );
    // The extended coverage settles after this one additional rewind.
    assert_eq!(
        iw_wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("rescan 4"),
        None
    );
}

#[tokio::test]
async fn should_rewind_to_min_checkpoint_across_owner_identities_sharing_a_wallet() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner_a = Identifier::from([0xAA; 32]);
    let owner_b = Identifier::from([0xAB; 32]);
    let contact_a = Identifier::from([0xA1; 32]);
    let contact_b = Identifier::from([0xB1; 32]);

    // Distinct registration slots: the fixture adds a missing owner at
    // index 0, which would replace owner A in the wallet's bucket.
    {
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let mut wm = wallet.identity().core.wallet_manager.write().await;
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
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

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    assert_eq!(
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("rescan"),
        Some(300)
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 300);
    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let guarded = |owner: &Identifier, contact: &Identifier| {
            info.identity_manager
                .managed_identity(owner)
                .unwrap()
                .dashpay()
                .rescan_triggered
                .contains(contact)
        };
        assert!(guarded(&owner_a, &contact_a));
        assert!(guarded(&owner_b, &contact_b));
        assert!(!guarded(&owner_a, &contact_b) && !guarded(&owner_b, &contact_a));
    }

    // The forward scan climbs past owner B's checkpoint; neither owner's
    // contact may pull the wallet back again.
    set_synced_height(&manager, wallet_id, 2_500).await;
    assert_eq!(
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("rescan 2"),
        None
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 2_500);
}

#[tokio::test]
async fn rescan_is_a_noop_when_synced_height_is_zero() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 0).await;

    let iw_wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        iw_wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("rescan"),
        None
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 0);
    let wm = manager.wallet_manager.read().await;
    assert!(wm
        .get_wallet_info(&wallet_id)
        .expect("info")
        .dashpay_backfill
        .covers(&owner, &contact, 0, 100));
}

/// The persisted half of the rescan guard, captured from a live manager
/// the way a host stores it: the wallet, its managed info (accounts and
/// cursor), its identities with the in-memory marks cleared, and the
/// backfill record from the last round the manager stored.
struct ReloadPersister {
    wallet: key_wallet::Wallet,
    managed: key_wallet::wallet::ManagedWalletInfo,
    identities: std::collections::BTreeMap<
        crate::wallet::identity::RegistrationIndex,
        crate::wallet::identity::ManagedIdentity,
    >,
    backfill: crate::changeset::DashPayBackfillRecord,
    stores: Mutex<Vec<(WalletId, PlatformWalletChangeSet)>>,
}

impl PlatformWalletPersistence for ReloadPersister {
    fn store_commits_inline(&self) -> bool {
        true
    }

    fn stores_dashpay_backfill(&self) -> bool {
        true
    }

    fn persistence_capabilities(&self) -> crate::changeset::PersistenceCapabilities {
        crate::changeset::PersistenceCapabilities::ATOMIC_CHANGESETS
            .union(crate::changeset::PersistenceCapabilities::ACCOUNT_ADDRESS_POOLS)
    }

    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.stores.lock().unwrap().push((wallet_id, changeset));
        Ok(())
    }

    noop_persistence!(flush);

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let wallet_id = self.wallet.compute_wallet_id();
        let mut wallet_identities = std::collections::BTreeMap::new();
        wallet_identities.insert(wallet_id, self.identities.clone());
        let mut wallets = std::collections::BTreeMap::new();
        wallets.insert(
            wallet_id,
            crate::changeset::ClientWalletStartState {
                wallet: self.wallet.clone(),
                wallet_info: self.managed.clone(),
                identity_manager: crate::changeset::IdentityManagerStartState {
                    wallet_identities,
                    ..Default::default()
                },
                unused_asset_locks: std::collections::BTreeMap::new(),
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

/// Snapshot `manager`'s wallet the way a relaunch would restore it: the
/// persisted cursor at `persisted_synced_height`, every in-memory
/// rescan mark gone, and the backfill record as the host last stored it
/// (`backfill`, or the record the manager holds when `None`).
async fn reload_snapshot(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
    owner: Identifier,
    persisted_synced_height: u32,
    backfill: Option<crate::changeset::DashPayBackfillRecord>,
) -> ReloadPersister {
    let wm = manager.wallet_manager.read().await;
    let wallet = wm.get_wallet(&wallet_id).unwrap().clone();
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    let mut managed = info.core_wallet.clone();
    managed.metadata.synced_height = persisted_synced_height;
    let mut identity = info
        .identity_manager
        .managed_identity(&owner)
        .unwrap()
        .clone();
    identity.dashpay_rescan_triggered_mut().clear();
    let mut identities = std::collections::BTreeMap::new();
    identities.insert(0, identity);
    ReloadPersister {
        wallet,
        managed,
        identities,
        backfill: backfill.unwrap_or_else(|| info.dashpay_backfill.clone()),
        stores: Mutex::default(),
    }
}

/// Bring a manager up from `persister` and hand back the restored wallet.
async fn reload(
    persister: ReloadPersister,
) -> (
    Arc<PlatformWalletManager<ReloadPersister>>,
    Arc<ReloadPersister>,
    WalletId,
) {
    let wallet_id = persister.wallet.compute_wallet_id();
    let persister = Arc::new(persister);
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::clone(&persister),
        handler,
    ));
    manager.load_from_persistor().await.unwrap();
    (manager, persister, wallet_id)
}

/// The backfill record the manager last stored, from the newest round
/// that carried one.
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
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    establish_receival_contact_unswept(&manager, &persister, wallet_id, owner, contact, 500, 500)
        .await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("initial coverage"),
        None
    );
    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        assert_eq!(
            info.dashpay_backfill.covered_from(&owner, &contact, 0),
            Some(0)
        );
    }
    set_synced_height(&manager, wallet_id, 1_000).await;
    {
        let mut wm = manager.wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap();
        managed.note_sent_request_core_height(contact, 100);
        managed.mark_sent_sweep_completed();
    }
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("older publication"),
        None
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 1_000);
}

#[tokio::test]
async fn should_resume_sent_only_backfill_after_restart() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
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
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    wallet
        .identity()
        .dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    set_synced_height(&manager, wallet_id, 1_000).await;
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("backfill"),
        Some(100)
    );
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
    let restored = restarted.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        restored
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("resume"),
        None
    );
    assert_eq!(synced_height_of(&restarted, wallet_id).await, 400);
}

/// dashpay/platform#4302. The cursor a rewind lowers is durable — the
#[tokio::test]
async fn rescan_resumes_from_the_persisted_cursor_after_a_reload_instead_of_rewinding_again() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    persister.stores.lock().unwrap().clear();

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("first pass"),
        Some(100)
    );

    // The record and the lowered cursor ride ONE round: a host that
    // stores the record has stored the cursor it vouches for.
    {
        let stores = persister.stores.lock().unwrap();
        let round = last_stored_record(&stores).expect("the rewind must persist its record");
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

    // The process dies while the rescan is climbing: the host persisted
    // the cursor at 400.
    let snapshot = reload_snapshot(&manager, wallet_id, owner, 400, None).await;
    let (restarted, restarted_persister, _) = reload(snapshot).await;
    let restored = restarted.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        restored
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("pass after reload"),
        None
    );
    {
        let wm = restarted.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        assert_eq!(info.core_wallet.synced_height(), 400);
        assert!(info
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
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

    // The climb completes: still no rewind, and the record reads complete.
    {
        let mut wm = restarted.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.core_wallet.update_synced_height(1_000);
    }
    assert_eq!(
        restored
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("pass at completion"),
        None
    );
    {
        let wm = restarted.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        assert!(info.dashpay_backfill.is_complete(1_000));
        assert_eq!(info.core_wallet.synced_height(), 1_000);
    }

    // Mutation check: the identical snapshot with the record withheld —
    // the in-memory-only behaviour — rewinds again. Restoring that
    // behaviour in the reconcile fails the assertions above, not this one.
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
        bare.get_wallet(&wallet_id)
            .await
            .expect("wallet")
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("pass without a record"),
        Some(100)
    );
}

#[tokio::test]
async fn rescan_reload_rewinds_for_a_contact_whose_checkpoint_dropped_below_its_covered_height() {
    use crate::wallet::identity::{ContactRequest, EstablishedContact};

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("first pass"),
        Some(100)
    );

    // Before the relaunch the persisted contact state learned an older
    // outgoing request (50), while the record still says "covered from
    // 100".
    let mut snapshot = reload_snapshot(&manager, wallet_id, owner, 400, None).await;
    let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 50, 0);
    let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], 100, 0);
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
            .get_wallet(&wallet_id)
            .await
            .expect("wallet")
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("pass after reload"),
        Some(50)
    );
    let wm = restarted.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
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
    let round = last_stored_record(&stores).expect("the deeper rewind persists its record");
    assert_eq!(
        round.core.as_ref().and_then(|core| core.synced_height),
        Some(50)
    );
}

#[tokio::test]
async fn rescan_reload_rearms_a_receival_contact_the_record_never_listed() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let covered = Identifier::from([0xBB; 32]);
    let newcomer = Identifier::from([0xCC; 32]);
    establish_receival_contact(&manager, &persister, wallet_id, owner, covered, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("first pass"),
        Some(100)
    );
    let record = {
        let wm = manager.wallet_manager.read().await;
        wm.get_wallet_info(&wallet_id)
            .unwrap()
            .dashpay_backfill
            .clone()
    };
    assert_eq!(record.covered().len(), 1);

    // The newcomer's account exists on this device by the time of the
    // relaunch, but the record on disk predates it.
    establish_receival_contact(&manager, &persister, wallet_id, owner, newcomer, 300, 300).await;
    let snapshot = reload_snapshot(&manager, wallet_id, owner, 400, Some(record)).await;
    let (restarted, _, _) = reload(snapshot).await;
    assert_eq!(
        restarted
            .get_wallet(&wallet_id)
            .await
            .expect("wallet")
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("pass after reload"),
        Some(300)
    );
    let wm = restarted.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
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
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let dashpay = wallet.identity().dashpay();
    assert_eq!(
        dashpay
            .reconcile_dashpay_rescan()
            .await
            .expect("first pass"),
        Some(100)
    );
    assert_eq!(rewind_epoch(&manager, wallet_id).await, 1);
    set_synced_height(&manager, wallet_id, 1_000).await;
    assert_eq!(
        dashpay.reconcile_dashpay_rescan().await.expect("steady"),
        None
    );

    dashpay
        .register_contact_account(
            &owner,
            &contact,
            1,
            test_receiving_xpub(&owner, &Identifier::from([0xDD; 32])),
        )
        .await
        .unwrap();
    assert_eq!(
        dashpay
            .reconcile_dashpay_rescan()
            .await
            .expect("pass after account 1"),
        Some(100)
    );
    let wm = manager.wallet_manager.read().await;
    let record = &wm.get_wallet_info(&wallet_id).unwrap().dashpay_backfill;
    assert_eq!(record.covered_from(&owner, &contact, 0), Some(100));
    assert_eq!(record.covered_from(&owner, &contact, 1), Some(100));
    let stores = persister.stores.lock().unwrap();
    assert_eq!(
        last_stored_record(&stores)
            .and_then(|cs| cs.dashpay_backfill.as_ref())
            .expect("a record round")
            .covered()
            .len(),
        2
    );
}

/// A contact's compact receiving xpub encrypted under `shared_key` — the
/// wire shape a contact sends us — so `register_external_contact_account`
/// can be driven without a signer.
fn encrypted_contact_xpub(
    owner: &Identifier,
    contact: &Identifier,
    shared_key: &[u8; 32],
) -> Vec<u8> {
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let w = key_wallet::wallet::Wallet::from_seed_bytes(
        *seed,
        Network::Testnet,
        WalletAccountCreationOptions::None,
    )
    .unwrap();
    let compact = crate::wallet::identity::crypto::dip14::derive_contact_xpub(
        &w,
        Network::Testnet,
        0,
        owner,
        contact,
    )
    .unwrap()
    .compact
    .to_bytes();
    platform_encryption::encrypt_extended_public_key(shared_key, &[0x11u8; 16], &compact)
}

/// (dashpay/platform#4302, the topple relaunch). Pin the invariant so a
/// registration-time rewind (#4740) cannot pick the outbound account up.
#[tokio::test]
async fn external_account_registration_leaves_the_scan_cursor_untouched() {
    use crate::wallet::identity::{ContactRequest, EstablishedContact};

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    let shared_key = [0x55u8; 32];
    let encrypted = encrypted_contact_xpub(&owner, &contact, &shared_key);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
            .unwrap();
        let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 1_226_329, 0);
        let incoming =
            ContactRequest::new(contact, owner, 0, 0, 0, encrypted.clone(), 1_226_329, 0);
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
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

/// The observed relaunch, end to end (dashpay/platform#4302, topple on
#[tokio::test]
async fn a_cold_start_with_persisted_accounts_and_record_leaves_the_cursor_at_the_tip() {
    use crate::wallet::identity::network::contact_requests::external_account_needs_rebuild;
    use crate::wallet::identity::{ContactRequest, EstablishedContact};
    use key_wallet::account::account_collection::DashpayAccountKey;

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contacts: Vec<Identifier> = (1..=8u8).map(|b| Identifier::from([b; 32])).collect();
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
            .unwrap();
        let managed = info.identity_manager.managed_identity_mut(&owner).unwrap();
        for (i, contact) in contacts.iter().enumerate() {
            let height = 1_226_329 + (i as u32) * 5_000;
            let outgoing = ContactRequest::new(owner, *contact, 0, 0, 0, vec![0u8; 96], height, 0);
            // The incoming request carries the ciphertext the outbound
            // account is built from, so the marker stamp accepts it.
            let ciphertext = encrypted_contact_xpub(&owner, contact, &[0x55u8; 32]);
            let incoming = ContactRequest::new(*contact, owner, 0, 0, 7, ciphertext, height, 0);
            managed
                .apply_established_contact(EstablishedContact::new(*contact, outgoing, incoming));
        }
    }
    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    // First session: the scan is at the tip when the contacts arrive.
    // Registration never moves the cursor here; the reconcile pass then
    // rewinds once to the earliest request height and records every
    // contact, every outbound registration stamps the marker, and the scan
    // climbs back to the tip.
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
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("first reconcile"),
        Some(1_226_329)
    );
    set_synced_height(&manager, wallet_id, 1_560_740).await;

    // The host persisted everything: accounts, contacts with the marker,
    // the record, the cursor at the tip. Cold start.
    let snapshot = reload_snapshot(&manager, wallet_id, owner, 1_560_740, None).await;
    let (restarted, _, _) = reload(snapshot).await;
    {
        let wm = restarted.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let managed = info.identity_manager.managed_identity(&owner).unwrap();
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
    let restored = restarted.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        restored
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile"),
        None
    );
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
    let restored = restarted.get_wallet(&wallet_id).await.unwrap();
    for contact in &contacts {
        {
            let mut wm = restarted.wallet_manager.write().await;
            let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
            let key = DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner.to_buffer(),
                friend_identity_id: contact.to_buffer(),
            };
            wallet.accounts.dashpay_external_accounts.remove(&key);
            info.core_wallet
                .accounts
                .dashpay_external_accounts
                .remove(&key);
        }
        let encrypted = encrypted_contact_xpub(&owner, contact, &shared_key);
        assert_eq!(
            restored
                .identity()
                .dashpay()
                .register_external_contact_account(
                    &owner,
                    &bare_identity(contact.to_buffer()),
                    &encrypted,
                    zeroize::Zeroizing::new(shared_key),
                )
                .await
                .expect("rebuild outbound"),
            crate::wallet::identity::network::contacts::ExternalAccountRegistration::Built
        );
    }
    assert_eq!(
        restored
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile"),
        None
    );
    assert_eq!(synced_height_of(&restarted, wallet_id).await, 1_560_740);
}

#[tokio::test]
async fn late_discovered_contacts_rewind_once_and_a_mid_climb_kill_resumes_from_the_cursor() {
    use crate::wallet::identity::network::contact_requests::external_account_needs_rebuild;
    use crate::wallet::identity::{ContactRequest, EstablishedContact};

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contacts: Vec<Identifier> = (1..=8u8).map(|b| Identifier::from([b; 32])).collect();
    let shared_key = [0x55u8; 32];
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
            .unwrap();
        let managed = info.identity_manager.managed_identity_mut(&owner).unwrap();
        for (i, contact) in contacts.iter().enumerate() {
            let height = 1_226_329 + (i as u32) * 5_000;
            let outgoing = ContactRequest::new(owner, *contact, 0, 0, 0, vec![0u8; 96], height, 0);
            let ciphertext = encrypted_contact_xpub(&owner, contact, &shared_key);
            let incoming = ContactRequest::new(*contact, owner, 0, 0, 7, ciphertext, height, 0);
            managed
                .apply_established_contact(EstablishedContact::new(*contact, outgoing, incoming));
        }
    }
    mark_sent_sweep_completed(&manager, wallet_id, owner).await;
    // The scan is already at the tip when the contacts are discovered.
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
    // The reconcile pass is what rewinds: once, to the earliest request
    // height, recording every contact on the round that lowers the cursor.
    assert_eq!(
        iw.dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile"),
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
        let record = lowering
            .dashpay_backfill
            .as_ref()
            .expect("the lowering round carries the record");
        assert_eq!((record.floor, record.rewound_from), (1_226_329, 1_560_731));
        // The last record written covers every contact, pair unchanged.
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

    // Killed mid-climb: the host persisted the cursor at 1_400_000.
    let snapshot = reload_snapshot(&manager, wallet_id, owner, 1_400_000, None).await;
    let (restarted, restarted_persister, _) = reload(snapshot).await;
    let restored = restarted.get_wallet(&wallet_id).await.unwrap();
    {
        let wm = restarted.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let managed = info.identity_manager.managed_identity(&owner).unwrap();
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
    // A drain that re-registers anyway is a no-op on accounts on file.
    for contact in &contacts {
        restored
            .identity()
            .dashpay()
            .register_contact_account(&owner, contact, 0, test_receiving_xpub(&owner, contact))
            .await
            .unwrap();
    }
    assert_eq!(
        restored
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile"),
        None
    );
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
    let record = &wm.get_wallet_info(&wallet_id).unwrap().dashpay_backfill;
    assert_eq!((record.floor, record.rewound_from), (1_226_329, 1_560_731));
    assert!(record.is_pending(1_400_000));
    assert!(record.is_complete(1_560_731));
}

/// launch skips the rescan (dashpay/platform#4302 review).
#[tokio::test]
async fn an_account_add_rewind_is_owed_to_the_next_record_round() {
    use key_wallet::account::{AccountType, StandardAccountType};
    use key_wallet::wallet::managed_wallet_info::managed_account_operations::ManagedAccountOperations;

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    set_synced_height(&manager, wallet_id, 1_000).await;
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.core_wallet.metadata.birth_height = 101;
        ManagedAccountOperations::add_managed_account_from_xpub(
            info,
            AccountType::Standard {
                index: ChildIndex::new_const(9),
                standard_account_type: StandardAccountType::BIP44Account,
            },
            test_receiving_xpub(&owner, &Identifier::from([0xEE; 32])),
        )
        .unwrap();
        assert_eq!(info.core_wallet.metadata.synced_height, 100);
        assert_eq!(info.dashpay_backfill.unpersisted_cursor, Some(100));
        assert_eq!(info.rewind_barrier.epoch(), 1);
    }

    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 200, 200).await;
    persister.stores.lock().unwrap().clear();
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile"),
        None
    );
    let stores = persister.stores.lock().unwrap();
    let round = last_stored_record(&stores).unwrap();
    let core = round.core.as_ref().unwrap();
    assert_eq!(core.synced_height, Some(100));
    assert!(core.synced_height_is_rewind);
}

/// A fresh manager recreating, born at 101, the wallet a host holds at
/// cursor 1000 with `backfill` on its row.
async fn recreate_on_host(
    backfill: crate::changeset::DashPayBackfillRecord,
) -> (
    Arc<PlatformWalletManager<ReloadPersister>>,
    Arc<ReloadPersister>,
    Arc<crate::wallet::PlatformWallet>,
    WalletId,
) {
    recreate_on_host_at(backfill, 1_000, None).await
}

/// [`recreate_on_host`] with the host row at `host_cursor`, and
/// optionally a `DurableCursors` entry already under the wallet's id
/// before the registration — what a same-id predecessor's commit,
/// accepted after the registration read its snapshot, leaves behind.
async fn recreate_on_host_at(
    backfill: crate::changeset::DashPayBackfillRecord,
    host_cursor: u32,
    leftover_entry: Option<crate::changeset::DurableCursor>,
) -> (
    Arc<PlatformWalletManager<ReloadPersister>>,
    Arc<ReloadPersister>,
    Arc<crate::wallet::PlatformWallet>,
    WalletId,
) {
    let (donor, _donor_persister, wallet_id) = make_wallet().await;
    let (wallet, mut managed) = {
        let wm = donor.wallet_manager.read().await;
        (
            wm.get_wallet(&wallet_id).unwrap().clone(),
            wm.get_wallet_info(&wallet_id).unwrap().core_wallet.clone(),
        )
    };
    managed.metadata.synced_height = host_cursor;
    let host = Arc::new(ReloadPersister {
        wallet,
        managed,
        identities: std::collections::BTreeMap::new(),
        backfill,
        stores: Mutex::default(),
    });
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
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

/// Register `(owner, contact)`'s receival account on a recreated wallet
/// and establish the contact at `checkpoint`.
async fn establish_on_recreated(
    manager: &Arc<PlatformWalletManager<ReloadPersister>>,
    host: &Arc<ReloadPersister>,
    wallet: &Arc<crate::wallet::PlatformWallet>,
    owner: Identifier,
    contact: Identifier,
    checkpoint: u32,
) {
    use crate::wallet::identity::{ContactRequest, EstablishedContact};
    let wallet_id = wallet.wallet_id();
    wallet
        .identity()
        .dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    let p = WalletPersister::new(wallet_id, Arc::clone(host) as _);
    let mut wm = manager.wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
    info.identity_manager
        .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
        .unwrap();
    let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], checkpoint, 0);
    let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], checkpoint, 0);
    info.identity_manager
        .managed_identity_mut(&owner)
        .unwrap()
        .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
    info.identity_manager
        .managed_identity_mut(&owner)
        .unwrap()
        .mark_sent_sweep_completed();
}

/// it should not (dashpay/platform#4302 review).
#[tokio::test]
async fn recreating_a_persisted_wallet_owes_its_lower_cursor_to_the_host() {
    let (manager, host, recreated, wallet_id) = recreate_on_host(Default::default()).await;
    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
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

    // A contact forward-covered at the built cursor.
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    establish_on_recreated(&manager, &host, &recreated, owner, contact, 200).await;
    host.stores.lock().unwrap().clear();
    assert_eq!(
        recreated
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile"),
        None
    );
    let stores = host.stores.lock().unwrap();
    let round = last_stored_record(&stores).unwrap();
    let core = round
        .core
        .as_ref()
        .expect("the owed reset rides the record round");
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

/// host's record said it was covered (dashpay/platform#4302 review).
#[tokio::test]
async fn a_recreated_wallet_rearms_coverage_for_receival_accounts_it_does_not_hold() {
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    let mut host_record = crate::changeset::DashPayBackfillRecord::default();
    host_record.record_pass(900, Some(200), [(owner, contact, 0, 200)]);
    let (manager, host, recreated, wallet_id) = recreate_on_host(host_record.clone()).await;
    {
        let wm = manager.wallet_manager.read().await;
        let record = &wm.get_wallet_info(&wallet_id).unwrap().dashpay_backfill;
        assert!(record.is_empty());
        assert!(!record.has_extent());
        assert_eq!(record.unpersisted_cursor, Some(100));
    }
    // The invalidation reached the host before anything else of this
    // registration did: the host would otherwise restore the old
    // coverage (and A's account rows) beside this wallet's advanced
    // cursor after a crash.
    let invalidated = first_store_is_an_empty_record(&host.stores.lock().unwrap());

    // The successor scans 101..1500 before the account exists, and the
    // host accepts that advance (which also pays the owed 100).
    accept_successor_advance(&manager, wallet_id, 1_500).await;
    host.stores.lock().unwrap().clear();
    establish_on_recreated(&manager, &host, &recreated, owner, contact, 200).await;
    assert_eq!(
        recreated
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile"),
        Some(200)
    );
    {
        let stores = host.stores.lock().unwrap();
        let round = last_stored_record(&stores).unwrap();
        let core = round.core.as_ref().unwrap();
        assert_eq!(core.synced_height, Some(200));
        assert!(core.synced_height_is_rewind);
    }

    // The crash case: the host restores A's account rows with the cursor
    // the successor persisted (1500) and whatever record it holds. With
    // the invalidated record the reload rewinds for A; with the old
    // record it would have trusted coverage over a range scanned without
    // A — which is what storing the invalidation first prevents.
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

/// Restore `wallet_id` the way a crash would — its accounts, `owner`'s
/// established contact and the cursor at `persisted_cursor` — once with
/// the record the publication stored over the host's (`replaced`) and
/// once with the coverage it replaced (`stale`). Only the stored record
/// may rewind for the contact; the stale one would have skipped the
/// range scanned without its account.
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
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let mut managed = info.core_wallet.clone();
        managed.metadata.synced_height = persisted_cursor;
        let mut identity = info
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
            .clone();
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
        let mut identities = std::collections::BTreeMap::new();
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
                .get_wallet(&wallet_id)
                .await
                .expect("wallet")
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("reconcile after reload"),
            expected,
            "{why}"
        );
    }
}

/// The successor scans to `height` and the host accepts that advance in
/// the successor's own epoch, which also pays any cursor it owed.
async fn accept_successor_advance(
    manager: &Arc<PlatformWalletManager<ReloadPersister>>,
    wallet_id: WalletId,
    height: u32,
) {
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    let mut durable = manager.durable_cursors.lock().await;
    let mut wm = manager.wallet_manager.write().await;
    wm.get_wallet_info_mut(&wallet_id)
        .unwrap()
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

/// The first thing `stores` received, which must be a record-only round
/// replacing the host's backfill record with an empty one.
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

/// (dashpay/platform#4302 review).
#[tokio::test]
async fn a_recreated_wallet_replaces_coverage_a_predecessor_stored_after_the_snapshot() {
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    // What the predecessor stored after this registration's snapshot.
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

/// (dashpay/platform#4302 review).
#[tokio::test]
async fn loading_drops_coverage_for_a_receival_account_the_wallet_did_not_restore() {
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    let mut host_record = crate::changeset::DashPayBackfillRecord::default();
    host_record.record_pass(1_000, Some(200), [(owner, contact, 0, 200)]);

    // The host restores the wallet without A's receival account.
    let (donor, _, wallet_id) = make_wallet().await;
    let (wallet, mut managed) = {
        let wm = donor.wallet_manager.read().await;
        (
            wm.get_wallet(&wallet_id).unwrap().clone(),
            wm.get_wallet_info(&wallet_id).unwrap().core_wallet.clone(),
        )
    };
    drop(donor);
    managed.metadata.synced_height = 1_000;
    let host = Arc::new(ReloadPersister {
        wallet,
        managed,
        identities: std::collections::BTreeMap::new(),
        backfill: host_record,
        stores: Mutex::default(),
    });
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
    manager.load_from_persistor().await.unwrap();

    first_store_is_an_empty_record(&host.stores.lock().unwrap());
    {
        let wm = manager.wallet_manager.read().await;
        assert!(wm
            .get_wallet_info(&wallet_id)
            .expect("info")
            .dashpay_backfill
            .is_empty());
    }

    // The scan advances without A; then A is registered again.
    accept_successor_advance(&manager, wallet_id, 1_500).await;
    let loaded = manager.get_wallet(&wallet_id).await.unwrap();
    establish_on_recreated(&manager, &host, &loaded, owner, contact, 200).await;
    assert_eq!(
        loaded
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile"),
        Some(200)
    );
}

/// before the wallet is published (dashpay/platform#4302 review).
#[tokio::test]
async fn loading_a_wallet_replaces_coverage_a_predecessor_stored_after_the_snapshot() {
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    let mut predecessor_record = crate::changeset::DashPayBackfillRecord::default();
    predecessor_record.record_pass(900, Some(200), [(owner, contact, 0, 200)]);

    let (donor, _, wallet_id) = make_wallet().await;
    let (wallet, mut managed) = {
        let wm = donor.wallet_manager.read().await;
        (
            wm.get_wallet(&wallet_id).unwrap().clone(),
            wm.get_wallet_info(&wallet_id).unwrap().core_wallet.clone(),
        )
    };
    drop(donor);
    managed.metadata.synced_height = 1_000;
    let host = Arc::new(ReloadPersister {
        wallet,
        managed,
        identities: std::collections::BTreeMap::new(),
        backfill: Default::default(),
        stores: Mutex::default(),
    });
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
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
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        assert_eq!(info.core_wallet.metadata.synced_height, 1_000);
        assert_eq!(info.dashpay_backfill.unpersisted_cursor, None);
    }

    accept_successor_advance(&manager, wallet_id, 1_500).await;
    let loaded = manager.get_wallet(&wallet_id).await.unwrap();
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

/// A host whose first `load` returns a stale snapshot and every later
/// one the current state: what a loader sees when a same-id predecessor
/// changed the host after the loader read its start state.
struct SequencedHost {
    stale: ReloadPersister,
    current: ReloadPersister,
    loads: std::sync::atomic::AtomicUsize,
    /// When set, the second `load` (the loader's re-read) reports that
    /// it has started and waits to be released.
    reread_gate: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
}

impl PlatformWalletPersistence for SequencedHost {
    fn store_commits_inline(&self) -> bool {
        self.current.store_commits_inline()
    }

    fn stores_dashpay_backfill(&self) -> bool {
        self.current.stores_dashpay_backfill()
    }

    fn persistence_capabilities(&self) -> crate::changeset::PersistenceCapabilities {
        self.current.persistence_capabilities()
    }

    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.current.store(wallet_id, changeset)
    }

    fn flush(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.current.flush(wallet_id)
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

/// (dashpay/platform#4302 review).
#[tokio::test]
async fn loading_after_a_predecessor_replaced_an_xpub_publishes_the_current_account() {
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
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
    // The stale snapshot: xpub A, covered from 200.
    let mut stale_record = crate::changeset::DashPayBackfillRecord::default();
    stale_record.record_pass(1_000, Some(200), [(owner, contact, 0, 200)]);
    let stale = reload_snapshot(&donor, wallet_id, owner, 1_000, Some(stale_record)).await;
    // The host now: the same key under xpub B, and no coverage yet.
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
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
    // The entry the removed predecessor left.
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
        wm.get_wallet_info(&wallet_id)
            .expect("info")
            .dashpay_backfill
            .covered_from(&owner, &contact, 0),
        None
    );
    assert_eq!(host.loads.load(std::sync::atomic::Ordering::SeqCst), 2);
}

/// run is after the re-read state is published (dashpay/platform#4302
#[tokio::test]
async fn the_loader_holds_the_cursor_lock_from_its_re_read_to_publication() {
    use std::future::Future;

    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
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
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(sdk, Arc::clone(&host), handler));
    // The entry a removed same-id predecessor left.
    manager
        .durable_cursors
        .lock()
        .await
        .insert(wallet_id, DurableCursor::at(1_000));

    let loader = tokio::spawn({
        let manager = Arc::clone(&manager);
        async move { manager.load_from_persistor().await }
    });
    // Bounded inside the closure: a running blocking task cannot be
    // cancelled, so a loader that skipped the re-read would otherwise
    // hang the test instead of failing it.
    tokio::task::spawn_blocking(move || {
        entered_rx.recv_timeout(std::time::Duration::from_secs(10))
    })
    .await
    .unwrap()
    .expect("the loader re-reads the host within the deadline");

    // A same-id registration queues for the cursor lock while the
    // re-read runs.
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

/// rewinds again: slow, never lossy (dashpay/platform#4302 review).
#[tokio::test]
async fn a_buffering_backend_keeps_the_backfill_record_in_memory_only() {
    let (manager, persister, wallet_id) = make_wallet().await;
    *persister.buffered.lock().unwrap() = true;
    *persister.fail_flushes.lock().unwrap() = true;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let durable_before = manager
        .durable_cursors
        .lock()
        .await
        .get(&wallet_id)
        .copied();
    persister.stores.lock().unwrap().clear();

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let dashpay = wallet.identity().dashpay();
    assert_eq!(
        dashpay.reconcile_dashpay_rescan().await.expect("reconcile"),
        Some(100)
    );
    assert_eq!(
        dashpay.reconcile_dashpay_rescan().await.expect("reconcile"),
        None
    );
    assert!(last_stored_record(&persister.stores.lock().unwrap()).is_none());
    assert_eq!(
        manager
            .durable_cursors
            .lock()
            .await
            .get(&wallet_id)
            .copied(),
        durable_before
    );
    {
        let wm = manager.wallet_manager.read().await;
        let record = &wm.get_wallet_info(&wallet_id).unwrap().dashpay_backfill;
        assert_eq!(record.covered_from(&owner, &contact, 0), Some(100));
        assert_eq!(record.unpersisted_cursor, None);
    }

    // A relaunch finds no record on the host and rewinds again.
    let snapshot =
        reload_snapshot(&manager, wallet_id, owner, 1_000, Some(Default::default())).await;
    let (restarted, _, _) = reload(snapshot).await;
    assert_eq!(
        restarted
            .get_wallet(&wallet_id)
            .await
            .expect("wallet")
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile after reload"),
        Some(100)
    );
}

/// (dashpay/platform#4302 review).
#[tokio::test]
async fn a_non_atomic_backend_keeps_the_backfill_record_in_memory_only() {
    let (manager, persister, wallet_id) = make_wallet().await;
    *persister.non_atomic.lock().unwrap() = true;
    *persister.partial_rounds.lock().unwrap() = true;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    persister.stores.lock().unwrap().clear();

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let dashpay = wallet.identity().dashpay();
    assert_eq!(
        dashpay.reconcile_dashpay_rescan().await.expect("reconcile"),
        Some(100)
    );
    assert_eq!(
        dashpay.reconcile_dashpay_rescan().await.expect("reconcile"),
        None
    );
    assert!(last_stored_record(&persister.stores.lock().unwrap()).is_none());
    let snapshot =
        reload_snapshot(&manager, wallet_id, owner, 1_000, Some(Default::default())).await;
    let (restarted, _, _) = reload(snapshot).await;
    assert_eq!(
        restarted
            .get_wallet(&wallet_id)
            .await
            .expect("wallet")
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile after reload"),
        Some(100)
    );
}

/// [`ReloadPersister`] behind an inline backend that does not attest
/// atomic changesets.
struct NonAtomicHost(Arc<ReloadPersister>);

impl PlatformWalletPersistence for NonAtomicHost {
    fn store_commits_inline(&self) -> bool {
        true
    }

    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.0.store(wallet_id, changeset)
    }

    fn flush(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.0.flush(wallet_id)
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        self.0.load()
    }
}

#[tokio::test]
async fn loading_on_a_non_atomic_backend_invalidates_the_hosts_record() {
    let (donor, donor_persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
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

    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(NonAtomicHost(Arc::clone(&host))),
        handler,
    ));
    manager.load_from_persistor().await.unwrap();
    first_store_is_an_empty_record(&host.stores.lock().unwrap());
    let wm = manager.wallet_manager.read().await;
    assert!(wm
        .get_wallet_info(&wallet_id)
        .expect("info")
        .dashpay_backfill
        .is_empty());
}

/// round (dashpay/platform#4302 review).
#[tokio::test]
async fn a_superseded_outbound_registration_writes_nothing_and_the_marker_stays_bound() {
    use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
    use crate::wallet::identity::{ContactRequest, EstablishedContact};
    use key_wallet::account::account_collection::DashpayAccountKey;

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0x01; 32]);
    let shared_key = [0x55u8; 32];
    // A: the payload an older build decrypted. B: the rotated request.
    let payload_a = encrypted_contact_xpub(&owner, &Identifier::from([0x02; 32]), &shared_key);
    let payload_b = encrypted_contact_xpub(&owner, &contact, &shared_key);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    {
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
            .unwrap();
        let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 8, payload_b.clone(), 100, 0);
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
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
    let key = DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: owner.to_buffer(),
        friend_identity_id: contact.to_buffer(),
    };
    let registrations = |stores: &[(WalletId, PlatformWalletChangeSet)]| {
        stores
            .iter()
            .filter(|(_, cs)| !cs.account_registrations.is_empty())
            .count()
    };

    // A's payload against the live B request, account absent: refused,
    // nothing written, nothing inserted.
    persister.stores.lock().unwrap().clear();
    assert_eq!(
        register(payload_a.clone()).await,
        ExternalAccountRegistration::Superseded
    );
    assert_eq!(registrations(&persister.stores.lock().unwrap()), 0);
    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        assert!(!info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .contains_key(&key));
    }

    // B builds: the account and the marker naming B ride ONE round.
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
            .expect("the marker rides the account's round");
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

    // A, having passed its early check before B was built, resumes: it
    // finds B's account under the guard and writes nothing.
    persister.stores.lock().unwrap().clear();
    assert_eq!(
        register(payload_a).await,
        ExternalAccountRegistration::AlreadyExisted
    );
    assert_eq!(registrations(&persister.stores.lock().unwrap()), 0);

    // What a restart restores: B's account, with B's marker, trusted.
    let (restarted, _, _) =
        reload(reload_snapshot(&manager, wallet_id, owner, 1_000, None).await).await;
    let wm = restarted.wallet_manager.read().await;
    assert_eq!(
        wm.get_wallet(&wallet_id)
            .expect("wallet")
            .accounts
            .dashpay_external_accounts[&key]
            .account_xpub,
        b_xpub
    );
    let established = wm
        .get_wallet_info(&wallet_id)
        .unwrap()
        .identity_manager
        .managed_identity(&owner)
        .unwrap()
        .dashpay()
        .established_contacts()[&contact]
        .clone();
    assert_eq!(established.external_account_reference, Some(8));
}

#[tokio::test]
async fn should_reset_the_stored_pool_in_the_round_that_registers_an_outbound_account() {
    use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
    use key_wallet::account::AccountType;

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0x01; 32]);
    let shared_key = [0x55u8; 32];
    // Two requests of one contact, carrying different xpubs.
    let original = encrypted_contact_xpub(&owner, &Identifier::from([0x02; 32]), &shared_key);
    let rotated = encrypted_contact_xpub(&owner, &contact, &shared_key);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let established = |account_reference: u32, payload: Vec<u8>| {
        let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
        let incoming =
            ContactRequest::new(contact, owner, 0, 0, account_reference, payload, 100, 0);
        EstablishedContact::new(contact, outgoing, incoming)
    };
    {
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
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
    // The one round that registered an account since the stores were
    // last cleared: the accounts it resets, and the addresses of the
    // pool snapshots it carries for the outbound account.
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

    // A first build: nothing is stored yet, and the round resets anyway.
    persister.stores.lock().unwrap().clear();
    assert_eq!(register(original).await, ExternalAccountRegistration::Built);
    let (resets, first_pool) = registration_round();
    assert_eq!(resets, vec![account_type]);
    assert!(!first_pool.is_empty());

    // The contact rotates; the sweep tears the stale account down and the
    // rebuild registers it again from the rotated request.
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .apply_established_contact(established(8, rotated.clone()));
        tear_down_stale_external_accounts(wallet, info, &owner, vec![contact]);
    }
    persister.stores.lock().unwrap().clear();
    assert_eq!(register(rotated).await, ExternalAccountRegistration::Built);
    let (resets, rebuilt_pool) = registration_round();
    assert_eq!(resets, vec![account_type]);
    assert!(!rebuilt_pool.is_empty() && rebuilt_pool.iter().all(|a| !first_pool.contains(a)));

    // A receiving account is built once from our own xpub.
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
    let owner = Identifier::from([0xAA; 32]);
    // A contact no other test registers, so the rendezvous holds only
    // this registration.
    let contact = Identifier::from([0x7D; 32]);
    let shared_key = [0x55u8; 32];
    let payload = encrypted_contact_xpub(&owner, &contact, &shared_key);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    {
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
            .unwrap();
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

    // A payment holds the gate. The registration is met at the
    // rendezvous right before it asks for the gate, so everything it
    // does ahead of that is done and only the gate can keep it pending:
    // it writes nothing, and it is not holding the manager lock while it
    // waits.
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
        registration.await.expect("register"),
        ExternalAccountRegistration::Built
    );
    assert!(registered());
}

/// under the guard and writes nothing (dashpay/platform#4302 review).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn competing_outbound_registrations_are_serialized_under_the_write_guard() {
    use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
    use crate::wallet::identity::{ContactRequest, EstablishedContact};
    use std::sync::atomic::Ordering;

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    // A contact no other test registers, so the rendezvous holds only these.
    let contact = Identifier::from([0x7E; 32]);
    let shared_key = [0x55u8; 32];
    let payload = encrypted_contact_xpub(&owner, &contact, &shared_key);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    {
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
            .unwrap();
        let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 7, payload.clone(), 100, 0);
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
    }
    let (release, gate) = std::sync::mpsc::channel::<()>();
    *persister.account_gate.lock().unwrap() = Some(gate);
    persister.stores.lock().unwrap().clear();

    // Both registrations pass the early read-guard check while the
    // account is absent, and meet at the rendezvous before either asks
    // for the write guard — so the loser can only learn that the account
    // exists from the re-check under that guard.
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

    // One of them holds the write guard inside its durable write.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !persister.gate_entered.load(Ordering::SeqCst) {
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        manager.wallet_manager.try_write().is_err() && manager.wallet_manager.try_read().is_err()
    );
    release.send(()).unwrap();

    let mut outcomes = vec![first.await.expect("first"), second.await.expect("second")];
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

/// stays stale so the sweep rebuilds (dashpay/platform#4302 review).
#[tokio::test]
async fn a_rejected_rotation_on_a_non_atomic_host_leaves_no_current_marker_on_disk() {
    use crate::wallet::identity::network::contact_requests::external_account_needs_rebuild;
    use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
    use crate::wallet::identity::{ContactRequest, EstablishedContact};
    use key_wallet::account::account_collection::DashpayAccountKey;

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0x01; 32]);
    let shared_key = [0x55u8; 32];
    let payload_old = encrypted_contact_xpub(&owner, &contact, &shared_key);
    let payload_new = encrypted_contact_xpub(&owner, &Identifier::from([0x02; 32]), &shared_key);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let establish = |reference: u32, payload: Vec<u8>| {
        let iw = iw.clone();
        let persister = Arc::clone(&persister);
        async move {
            let p = WalletPersister::new(wallet_id, persister as _);
            let mut wm = iw.core.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
            if info.identity_manager.managed_identity(&owner).is_none() {
                info.identity_manager
                    .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                    .unwrap();
            }
            let managed = info.identity_manager.managed_identity_mut(&owner).unwrap();
            let marker = managed
                .dashpay()
                .established_contacts()
                .get(&contact)
                .and_then(|c| c.external_account_reference);
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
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

    // Built on an atomic host from request 7: account and marker together.
    establish(7, payload_old.clone()).await;
    assert_eq!(
        register(payload_old).await.expect("first build"),
        ExternalAccountRegistration::Built
    );

    // The contact rotates to request 8 and the sweep tears the account
    // down in memory; the host still holds the old one. The host now
    // has no atomic rounds and rejects the rebuilt account and pool.
    establish(8, payload_new.clone()).await;
    {
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        };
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
        .get_wallet_info(&wallet_id)
        .unwrap()
        .identity_manager
        .managed_identity(&owner)
        .unwrap()
        .dashpay()
        .established_contacts()[&contact]
        .clone();
    assert_eq!(established.external_account_reference, Some(7));
    assert!(external_account_needs_rebuild(&established, true));
}

/// is still current (dashpay/platform#4302 review).
#[tokio::test]
async fn a_late_completion_never_stamps_a_durable_marker() {
    use crate::wallet::identity::network::contact_requests::external_account_needs_rebuild;
    use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
    use crate::wallet::identity::{ContactRequest, EstablishedContact};
    use key_wallet::account::account_collection::DashpayAccountKey;

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0x01; 32]);
    let shared_key = [0x55u8; 32];
    let payload = encrypted_contact_xpub(&owner, &contact, &shared_key);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let set_request = |reference: u32| {
        let iw = iw.clone();
        let persister = Arc::clone(&persister);
        let payload = payload.clone();
        async move {
            let p = WalletPersister::new(wallet_id, persister as _);
            let mut wm = iw.core.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
            if info.identity_manager.managed_identity(&owner).is_none() {
                info.identity_manager
                    .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                    .unwrap();
            }
            let managed = info.identity_manager.managed_identity_mut(&owner).unwrap();
            let marker = managed
                .dashpay()
                .established_contacts()
                .get(&contact)
                .and_then(|c| c.external_account_reference);
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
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
            wm.get_wallet_info(&wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity(&owner)
                .unwrap()
                .dashpay()
                .established_contacts()[&contact]
                .clone()
        }
    };

    // Built from request 7: registration binds the marker.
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
            .expect("register"),
        ExternalAccountRegistration::Built
    );
    assert_eq!(established().await.external_account_reference, Some(7));

    // A rotation to request 8 reuses the ciphertext; the sweep tears the
    // account down in memory while the host still holds the old one.
    set_request(8).await;
    {
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        };
        let mut wm = manager.wallet_manager.write().await;
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
        wallet.accounts.dashpay_external_accounts.remove(&key);
        info.core_wallet
            .accounts
            .dashpay_external_accounts
            .remove(&key);
    }
    persister.stores.lock().unwrap().clear();

    // The first build's completion arrives now.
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

    // Cold restoration keeps the stale marker, so the sweep rebuilds.
    let (restarted, _, _) =
        reload(reload_snapshot(&manager, wallet_id, owner, 1_000, None).await).await;
    let restored = {
        let wm = restarted.wallet_manager.read().await;
        wm.get_wallet_info(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
            .dashpay()
            .established_contacts()[&contact]
            .clone()
    };
    assert_eq!(restored.external_account_reference, Some(7));
    assert!(external_account_needs_rebuild(&restored, true));

    // While the bound marker is current, completion still heals the
    // broken flag.
    set_request(7).await;
    {
        let mut wm = manager.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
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

/// (dashpay/platform#4302 review).
#[tokio::test]
async fn outbound_markers_stay_in_memory_where_the_account_is_not_durably_written() {
    use crate::wallet::identity::network::contact_requests::external_account_needs_rebuild;
    use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
    use crate::wallet::identity::{ContactRequest, EstablishedContact};

    for buffered in [true, false] {
        let (manager, persister, wallet_id) = make_wallet().await;
        if buffered {
            *persister.buffered.lock().unwrap() = true;
            *persister.fail_flushes.lock().unwrap() = true;
        } else {
            *persister.no_account_writer.lock().unwrap() = true;
        }
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0x01; 32]);
        let shared_key = [0x55u8; 32];
        let payload = encrypted_contact_xpub(&owner, &contact, &shared_key);
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let iw = wallet.identity();
        {
            let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
            let mut wm = iw.core.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
            info.identity_manager
                .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
                .unwrap();
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
            let incoming = ContactRequest::new(contact, owner, 0, 0, 8, payload.clone(), 100, 0);
            info.identity_manager
                .managed_identity_mut(&owner)
                .unwrap()
                .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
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
                .expect("register"),
            ExternalAccountRegistration::Built
        );
        iw.dashpay()
            .note_external_account_registered(&owner, &contact, &payload)
            .await;
        // A flush on the buffering backend fails and drops the round.
        if buffered {
            assert!(wallet.flush_persist().is_err());
        }

        // Memory keeps the self-heal marker; no row on disk carries it.
        let established = {
            let wm = manager.wallet_manager.read().await;
            wm.get_wallet_info(&wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity(&owner)
                .unwrap()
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
        assert_eq!(marked_rows, 0, "buffered: {buffered}");

        // A cold reload from such a backend does not trust a marker it
        // hands back, even one an earlier configuration wrote.
        let snapshot = Arc::new(reload_snapshot(&manager, wallet_id, owner, 1_000, None).await);
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let restarted = if buffered {
            let host = Arc::new(BufferedHost {
                inner: Arc::clone(&snapshot),
                fail_flushes: std::sync::atomic::AtomicBool::new(false),
            });
            let manager = Arc::new(PlatformWalletManager::new(sdk, host, handler));
            manager.load_from_persistor().await.unwrap();
            let wm = manager.wallet_manager.read().await;
            wm.get_wallet_info(&wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity(&owner)
                .unwrap()
                .dashpay()
                .established_contacts()[&contact]
                .clone()
        } else {
            let host = Arc::new(NonAtomicHost(Arc::clone(&snapshot)));
            let manager = Arc::new(PlatformWalletManager::new(sdk, host, handler));
            manager.load_from_persistor().await.unwrap();
            let wm = manager.wallet_manager.read().await;
            wm.get_wallet_info(&wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity(&owner)
                .unwrap()
                .dashpay()
                .established_contacts()[&contact]
                .clone()
        };
        assert_eq!(
            restarted.external_account_reference, None,
            "buffered: {buffered}"
        );
        assert!(external_account_needs_rebuild(&restarted, true));
    }
}

/// A wallet with one established contact whose outbound account is
/// registered and whose marker (7) is stamped: the state the restored-
/// marker validation runs against.
async fn wallet_with_a_marked_outbound_account() -> (
    Arc<PlatformWalletManager<RecordingPersister>>,
    WalletId,
    Identifier,
    Identifier,
    key_wallet::account::account_collection::DashpayAccountKey,
) {
    use crate::wallet::identity::{ContactRequest, EstablishedContact};
    use key_wallet::account::account_collection::DashpayAccountKey;

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0x01; 32]);
    let shared_key = [0x55u8; 32];
    let encrypted = encrypted_contact_xpub(&owner, &contact, &shared_key);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    {
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
            .unwrap();
        let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 7, encrypted.clone(), 100, 0);
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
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
    let key = DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: owner.to_buffer(),
        friend_identity_id: contact.to_buffer(),
    };
    (manager, wallet_id, owner, contact, key)
}

/// rebuilds the account from the current xpub (dashpay/platform#4302
#[tokio::test]
async fn a_restored_marker_is_not_trusted_over_a_pool_its_current_xpub_does_not_derive() {
    use crate::wallet::identity::network::contact_requests::external_account_needs_rebuild;

    let (manager, wallet_id, owner, contact, key) = wallet_with_a_marked_outbound_account().await;

    for (rotated, marker) in [(false, Some(7)), (true, None)] {
        let mut snapshot = reload_snapshot(&manager, wallet_id, owner, 1_000, None).await;
        if rotated {
            // The host replaced the account's xpub and kept the old rows.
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
            .get_wallet_info(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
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

/// validates a marker it would otherwise trust (dashpay/platform#4302
#[tokio::test]
async fn restored_pools_are_validated_only_where_a_marker_could_be_trusted() {
    use crate::manager::pool_validations_on_this_thread as validations;

    let (manager, wallet_id, owner, contact, key) = wallet_with_a_marked_outbound_account().await;
    // Rotated, so a validation would distrust the marker if it ran.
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
    // No marker restored: nothing to validate.
    let before = validations();
    let _ = reload(snapshot(false).await).await;
    assert_eq!(validations(), before);

    // A backend that cannot keep markers: all are cleared, none validated.
    let before = validations();
    let host = Arc::new(NonAtomicHost(Arc::new(snapshot(true).await)));
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
    let restarted = Arc::new(PlatformWalletManager::new(sdk, host, handler));
    restarted.load_from_persistor().await.unwrap();
    assert_eq!(validations(), before);
    {
        let wm = restarted.wallet_manager.read().await;
        assert_eq!(
            wm.get_wallet_info(&wallet_id)
                .expect("info")
                .identity_manager
                .managed_identity(&owner)
                .expect("owner")
                .dashpay()
                .established_contacts()[&contact]
                .external_account_reference,
            None
        );
    }

    // A marker an eligible backend would trust is still validated.
    let before = validations();
    let _ = reload(snapshot(true).await).await;
    assert!(validations() > before);
}

/// [`ReloadPersister`] behind a backend whose `store` only buffers, with
/// a `flush` that can be made to fail transiently.
struct BufferedHost {
    inner: Arc<ReloadPersister>,
    fail_flushes: std::sync::atomic::AtomicBool,
}

impl PlatformWalletPersistence for BufferedHost {
    fn stores_dashpay_backfill(&self) -> bool {
        true
    }

    fn persistence_capabilities(&self) -> crate::changeset::PersistenceCapabilities {
        crate::changeset::PersistenceCapabilities::ATOMIC_CHANGESETS
    }

    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.inner.store(wallet_id, changeset)
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        if self.fail_flushes.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Transient,
                "injected flush failure",
            ));
        }
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        self.inner.load()
    }
}

/// disk (dashpay/platform#4302 review).
#[tokio::test]
async fn a_buffering_backend_flushes_the_replaced_record_before_publishing() {
    let (donor, donor_persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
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
    let host = Arc::new(BufferedHost {
        inner: Arc::clone(&snapshot),
        fail_flushes: std::sync::atomic::AtomicBool::new(true),
    });
    let manager_over = |host: &Arc<BufferedHost>| {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        Arc::new(PlatformWalletManager::new(sdk, Arc::clone(host), handler))
    };

    let manager = manager_over(&host);
    let error = match manager.load_from_persistor().await {
        Ok(_) => panic!("the replacement did not commit, so the wallet is not published"),
        Err(error) => error,
    };
    std::assert_matches!(
            &error,
            crate::error::PlatformWalletError::PersisterFlush(source)
                if source.kind() == Some(PersistenceErrorKind::Transient),
        "the flush failure keeps its own type and kind: {error:?}");
    assert!(manager.get_wallet(&wallet_id).await.is_none());

    host.fail_flushes
        .store(false, std::sync::atomic::Ordering::SeqCst);
    snapshot.stores.lock().unwrap().clear();
    let manager = manager_over(&host);
    manager.load_from_persistor().await.unwrap();
    first_store_is_an_empty_record(&snapshot.stores.lock().unwrap());
}

/// (dashpay/platform#4302 review).
#[tokio::test]
async fn loading_a_covering_record_below_the_hosts_cursor_writes_the_loaded_cursor_with_it() {
    let (donor, donor_persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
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
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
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
        let core = first
            .core
            .as_ref()
            .expect("the loaded cursor rides the replacement round");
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
        wm.get_wallet_info(&wallet_id)
            .expect("info")
            .dashpay_backfill
            .unpersisted_cursor,
        None
    );
}

/// against it (dashpay/platform#4302 review).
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
        wm.get_wallet_info(&wallet_id)
            .expect("info")
            .dashpay_backfill
            .unpersisted_cursor,
        Some(100)
    );
}

#[tokio::test]
async fn a_leftover_cursor_entry_wins_without_a_host_row_and_the_lower_built_cursor_is_owed() {
    let (donor, _, wallet_id) = make_wallet().await;
    drop(donor);
    let persister = Arc::new(RecordingPersister::default()); // `load` returns no rows
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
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
        wm.get_wallet_info(&wallet_id)
            .expect("info")
            .dashpay_backfill
            .unpersisted_cursor,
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
            wm.get_wallet_info(&wallet_id).unwrap().core_wallet.clone(),
        )
    };
    drop(donor);
    managed.metadata.synced_height = 100;
    let host = Arc::new(ReloadPersister {
        wallet,
        managed,
        identities: std::collections::BTreeMap::new(),
        backfill: Default::default(),
        stores: Mutex::default(),
    });
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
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
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    assert_eq!(info.core_wallet.metadata.synced_height, 100);
    assert_eq!(info.dashpay_backfill.unpersisted_cursor, Some(100));
}

/// return early and leave it vouching on disk (dashpay/platform#4302
#[tokio::test]
async fn coverage_for_a_removed_receival_account_is_pruned_and_stored() {
    use key_wallet::account::account_collection::DashpayAccountKey;

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let dashpay = wallet.identity().dashpay();
    assert_eq!(
        dashpay.reconcile_dashpay_rescan().await.expect("rewind"),
        Some(100)
    );

    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.core_wallet
            .accounts
            .dashpay_receival_accounts
            .remove(&DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner.to_buffer(),
                friend_identity_id: contact.to_buffer(),
            });
    }
    persister.stores.lock().unwrap().clear();
    assert_eq!(
        dashpay.reconcile_dashpay_rescan().await.expect("prune"),
        None
    );
    {
        let stores = persister.stores.lock().unwrap();
        let round = last_stored_record(&stores).unwrap();
        assert!(round.dashpay_backfill.as_ref().unwrap().is_empty());
    }
    let wm = manager.wallet_manager.read().await;
    assert!(wm
        .get_wallet_info(&wallet_id)
        .expect("info")
        .dashpay_backfill
        .is_empty());
}

/// that actually watched it (dashpay/platform#4302 review).
#[tokio::test]
async fn receival_registration_invalidates_in_flight_scans() {
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    let (manager, _persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    let generation = |wm: &key_wallet_manager::WalletManager<
        crate::wallet::platform_wallet::PlatformWalletInfo,
    >| {
        WalletInfoInterface::account_generation(wm.get_wallet_info(&wallet_id).unwrap())
    };
    let before = generation(&*manager.wallet_manager.read().await);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    wallet
        .identity()
        .dashpay()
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

/// (dashpay/platform#4302 review).
#[tokio::test]
async fn a_panicking_record_store_leaves_no_coverage_and_keeps_the_cursor_it_owed() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let first = Identifier::from([0xBB; 32]);
    let later = Identifier::from([0xCC; 32]);
    establish_receival_contact(&manager, &persister, wallet_id, owner, first, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    persister.stores.lock().unwrap().clear();
    *persister.panic_next_store.lock().unwrap() = true;

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let panicking = {
        let wallet = Arc::clone(&wallet);
        tokio::spawn(async move { wallet.identity().dashpay().reconcile_dashpay_rescan().await })
    };
    assert!(panicking.await.expect_err("the store panicked").is_panic());
    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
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
    wallet
        .identity()
        .dashpay()
        .reconcile_dashpay_rescan()
        .await
        .unwrap();
    let stores = persister.stores.lock().unwrap();
    let round = last_stored_record(&stores).unwrap();
    let core = round.core.as_ref().unwrap();
    assert_eq!(core.synced_height, Some(100));
    assert!(core.synced_height_is_rewind);
    let record = round.dashpay_backfill.as_ref().unwrap();
    assert_eq!(record.covered_from(&owner, &first, 0), Some(100));
    assert_eq!(record.covered_from(&owner, &later, 0), Some(200));
}

/// and the next launch would skip the rescan (dashpay/platform#4302
#[tokio::test]
async fn a_failed_record_round_is_retried_with_the_cursor_it_owed() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let first = Identifier::from([0xBB; 32]);
    let later = Identifier::from([0xCC; 32]);
    establish_receival_contact(&manager, &persister, wallet_id, owner, first, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    persister.stores.lock().unwrap().clear();
    *persister.fail_stores.lock().unwrap() = true;

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("pass whose store fails"),
        Some(100)
    );
    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        assert_eq!(info.core_wallet.synced_height(), 100);
        assert!(info
            .dashpay_backfill
            .covered_from(&owner, &first, 0)
            .is_none());
        assert_eq!(info.dashpay_backfill.unpersisted_cursor, Some(100));
        assert!(!info
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
            .dashpay()
            .rescan_triggered
            .contains(&first));
    }

    // Another contact turns up, forward-covered at the rewound cursor —
    // exactly the round that used to store `first` without a cursor.
    *persister.fail_stores.lock().unwrap() = false;
    establish_receival_contact(&manager, &persister, wallet_id, owner, later, 200, 200).await;
    persister.stores.lock().unwrap().clear();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("retry pass"),
        None
    );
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
        wm.get_wallet_info(&wallet_id)
            .unwrap()
            .dashpay_backfill
            .unpersisted_cursor,
        None
    );
}

/// (dashpay/platform#4302 review).
#[tokio::test]
async fn a_marked_contact_whose_checkpoint_dropped_is_rewound_not_recorded_lower() {
    use crate::wallet::identity::{ContactRequest, EstablishedContact};

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("first pass"),
        Some(100)
    );
    // The scan climbs; then an older outgoing publication becomes known.
    set_synced_height(&manager, wallet_id, 400).await;
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 50, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], 100, 0);
        let managed = info.identity_manager.managed_identity_mut(&owner).unwrap();
        managed.apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        assert!(managed.dashpay().rescan_triggered.contains(&contact));
    }
    persister.stores.lock().unwrap().clear();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("pass after the drop"),
        Some(50)
    );
    assert_eq!(synced_height(&manager, wallet_id).await, 50);
    let stores = persister.stores.lock().unwrap();
    let round = last_stored_record(&stores).expect("the deeper rewind stores its record");
    assert_eq!(
        round.core.as_ref().and_then(|core| core.synced_height),
        Some(50)
    );
    let record = round.dashpay_backfill.as_ref().unwrap();
    assert_eq!(record.covered_from(&owner, &contact, 0), Some(50));
    assert_eq!((record.floor, record.rewound_from), (50, 1_000));
}

/// (dashpay/platform#4302 review). The latch never clears, so the pass's
#[tokio::test]
async fn a_latched_persistence_fault_keeps_the_record_off_disk() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    wallet
        .identity()
        .operations
        .sync_fault
        .store(true, std::sync::atomic::Ordering::Relaxed);
    persister.stores.lock().unwrap().clear();

    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("pass under a latched fault"),
        Some(100)
    );
    assert!(persister.stores.lock().unwrap().is_empty());
    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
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
        wm.get_wallet_info_mut(&wallet_id)
            .unwrap()
            .core_wallet
            .update_synced_height(1_000);
    }
    for _ in 0..2 {
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("later pass under the latched fault"),
            None
        );
    }
    assert!(persister.stores.lock().unwrap().is_empty());
    let wm = manager.wallet_manager.read().await;
    assert_eq!(
        wm.get_wallet_info(&wallet_id)
            .expect("info")
            .core_wallet
            .synced_height(),
        1_000
    );
}

/// to it again (dashpay/platform#4302 review). The coverage is kept for
#[tokio::test]
async fn a_permanently_refused_record_is_kept_for_the_session_without_rewinding_again() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 100, 100).await;
    set_synced_height(&manager, wallet_id, 1_000).await;
    persister.stores.lock().unwrap().clear();
    *persister.refuse_stores.lock().unwrap() = true;

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("pass whose store is refused"),
        Some(100)
    );
    assert_eq!(
        persister
            .refused_attempts
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    {
        let wm = manager.wallet_manager.read().await;
        let record = &wm.get_wallet_info(&wallet_id).unwrap().dashpay_backfill;
        assert_eq!(record.covered_from(&owner, &contact, 0), Some(100));
        assert_eq!(record.unpersisted_cursor, Some(100));
        assert!(record.store_refused);
    }

    // The rescan climbs back past the contact over several advances,
    // with a sweep after each. None may rewind again or retry the store.
    for height in [400, 700, 1_000] {
        {
            let mut wm = manager.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .unwrap()
                .core_wallet
                .update_synced_height(height);
        }
        assert_eq!(
            wallet
                .identity()
                .dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("later pass"),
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

/// (dashpay/platform#4302 review).
#[tokio::test]
async fn a_rewind_above_the_hosts_cursor_writes_no_cursor() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 800, 800).await;
    set_synced_height(&manager, wallet_id, 100).await;
    // Memory advances to 1000; the host still holds 100.
    {
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let mut wm = wallet.identity().core.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .unwrap()
            .core_wallet
            .update_synced_height(1_000);
    }
    persister.stores.lock().unwrap().clear();

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile"),
        Some(800)
    );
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

/// justified by a rewind the host never saw (dashpay/platform#4302
#[tokio::test]
async fn a_manual_rescan_reset_rides_the_next_record_round() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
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

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile"),
        None
    );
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

/// Reset the cursor to `from` the way the app's "rescan blockchain"
/// does, then model the rescan climbing back to `to` with the adapter
/// committing an advance from rewind epoch `host_epoch`.
async fn reset_then_climb(
    manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    wallet_id: WalletId,
    from: u32,
    to: u32,
    host_epoch: u64,
) {
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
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
    wm.get_wallet_info_mut(&wallet_id)
        .unwrap()
        .core_wallet
        .update_synced_height(to);
    durable.insert(
        wallet_id,
        crate::changeset::DurableCursor {
            height: to,
            advance_epoch: Some(host_epoch),
        },
    );
}

/// dashpay/platform#4302 device check: a manual reset owes the host the
#[tokio::test]
async fn an_owed_cursor_the_host_has_climbed_past_is_dropped_not_written() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    set_synced_height(&manager, wallet_id, 1_000).await;
    reset_then_climb(&manager, wallet_id, 100, 1_000, 1).await;
    assert_eq!(rewind_epoch(&manager, wallet_id).await, 1);

    establish_receival_contact(
        &manager, &persister, wallet_id, owner, contact, 1_200, 1_200,
    )
    .await;
    persister.stores.lock().unwrap().clear();
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile"),
        None
    );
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
    let record = &wm.get_wallet_info(&wallet_id).unwrap().dashpay_backfill;
    assert_eq!(record.unpersisted_cursor, None);
    assert_eq!(record.covered_from(&owner, &contact, 0), Some(1_200));
}

#[tokio::test]
async fn an_owed_cursor_is_still_paid_when_the_host_only_advanced_before_the_reset() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    set_synced_height(&manager, wallet_id, 1_000).await;
    // The host's last accepted advance is from epoch 0, before the reset
    // (epoch 1); memory has not moved since the reset.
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
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    wallet
        .identity()
        .dashpay()
        .reconcile_dashpay_rescan()
        .await
        .unwrap();
    let stores = persister.stores.lock().unwrap();
    let round = last_stored_record(&stores).unwrap();
    let core = round.core.as_ref().unwrap();
    assert_eq!(core.synced_height, Some(100));
    assert!(core.synced_height_is_rewind);
}

#[tokio::test]
async fn should_rescan_a_new_contacts_blocks_after_a_restart_that_follows_a_chain_truncation() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    follow_fork_after_the_host_accepted(&manager, wallet_id, 1_000, 999).await;
    assert_eq!(synced_height(&manager, wallet_id).await, 999);

    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 999, 999).await;
    persister.stores.lock().unwrap().clear();
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile"),
        None
    );
    let round = {
        let stores = persister.stores.lock().unwrap();
        last_stored_record(&stores)
            .expect("the contact's coverage is stored")
            .clone()
    };
    let record = round.dashpay_backfill.clone().unwrap();
    assert_eq!(record.covered_from(&owner, &contact, 0), Some(999));

    // The process dies before the new branch's block 1000 is scanned: the
    // relaunch restores the cursor the host holds and the record it
    // stored — the only two things that decide where its scan resumes.
    let host_cursor = manager.durable_cursors.lock().await[&wallet_id].height;
    let snapshot = reload_snapshot(&manager, wallet_id, owner, host_cursor, Some(record)).await;
    let (restarted, _, _) = reload(snapshot).await;
    restarted
        .get_wallet(&wallet_id)
        .await
        .unwrap()
        .identity()
        .dashpay()
        .reconcile_dashpay_rescan()
        .await
        .unwrap();
    assert_eq!(synced_height_of(&restarted, wallet_id).await, 999);

    let core = round
        .core
        .as_ref()
        .expect("the truncated cursor rides the round that stores the coverage");
    assert_eq!(core.synced_height, Some(999));
    assert!(core.synced_height_is_rewind);
}

#[tokio::test]
async fn a_chain_truncation_alone_is_owed_to_the_next_record_round() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    set_synced_height(&manager, wallet_id, 400).await;
    establish_receival_contact(&manager, &persister, wallet_id, owner, contact, 500, 500).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let dashpay = wallet.identity().dashpay();
    assert_eq!(
        dashpay.reconcile_dashpay_rescan().await.expect("reconcile"),
        None
    );
    follow_fork_after_the_host_accepted(&manager, wallet_id, 1_000, 999).await;
    persister.stores.lock().unwrap().clear();

    assert_eq!(
        dashpay
            .reconcile_dashpay_rescan()
            .await
            .expect("sweep after the fork"),
        None
    );
    let stores = persister.stores.lock().unwrap();
    let round = last_stored_record(&stores).expect("the owed cursor alone runs a round");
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
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    follow_fork_after_the_host_accepted(&manager, wallet_id, 1_000, 999).await;
    let epoch = rewind_epoch(&manager, wallet_id).await;
    {
        let mut durable = manager.durable_cursors.lock().await;
        let mut wm = manager.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .unwrap()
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
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .expect("reconcile"),
        None
    );
    let stores = persister.stores.lock().unwrap();
    let round = last_stored_record(&stores).unwrap();
    assert!(
        round.core.is_none(),
        "no paid truncation cursor rides the round: {:?}",
        round.core.as_ref().and_then(|core| core.synced_height)
    );
}

/// The scan reaches `tip` and the adapter commits that advance; then a
/// fork replaces the chain above `fork`, the last chain lock, and the
/// engine truncates the wallet to it. The truncation is not mirrored to
/// the persister, so the host keeps `tip`.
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
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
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
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    let wm = manager.wallet_manager.read().await;
    wm.get_wallet_info(&wallet_id)
        .unwrap()
        .core_wallet
        .synced_height()
}

#[tokio::test]
async fn confirm_flips_sent_payment_pending_to_confirmed() {
    use crate::wallet::identity::types::dashpay::payment::{
        PaymentDirection, PaymentEntry, PaymentStatus,
    };

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    let txid = "a".repeat(64);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();

    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .record_dashpay_payment(
                txid.clone(),
                PaymentEntry::new_sent(contact, 50_000, Some("dinner".into())),
                &p,
            )
            .unwrap();
    }

    // Read the current entry under a short-lived read lock.
    async fn read_entry(
        iw: &IdentityWallet<SpvBroadcaster>,
        wallet_id: &WalletId,
        owner: &Identifier,
        txid: &str,
    ) -> PaymentEntry {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(wallet_id).unwrap();
        info.identity_manager
            .managed_identity(owner)
            .unwrap()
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

    // A confirmed detection flips it to Confirmed, preserving fields.
    super::confirm_sent_payment_by_txid(&iw.core.wallet_manager, &wallet_id, &p, &txid).await;
    let entry = read_entry(iw, &wallet_id, &owner, &txid).await;
    assert_eq!(entry.status, PaymentStatus::Confirmed);
    assert_eq!(entry.direction, PaymentDirection::Sent);
    assert_eq!(entry.amount_duffs, 50_000);
    assert_eq!(entry.memo.as_deref(), Some("dinner"));

    // Idempotent: a second confirmed re-detection changes nothing.
    super::confirm_sent_payment_by_txid(&iw.core.wallet_manager, &wallet_id, &p, &txid).await;
    assert_eq!(
        read_entry(iw, &wallet_id, &owner, &txid).await.status,
        PaymentStatus::Confirmed
    );
}

#[tokio::test]
async fn block_processed_confirms_sent_payment() {
    use dashcore::blockdata::transaction::Transaction;
    use dashcore::{BlockHash, TxIn};
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::account::AccountType;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
    use key_wallet::WalletCoreBalance;
    use key_wallet_manager::WalletEvent;

    use crate::wallet::identity::types::dashpay::payment::{PaymentEntry, PaymentStatus};

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

    // The sent transaction; `tx.txid()` is the payment-entry key, so the
    // entry and the confirming record agree on the same display-order
    // txid string the confirm path looks up.
    let tx = Transaction {
        version: 2,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: dashcore::OutPoint::new(
                dashcore::Txid::from_byte_array([0x5f; 32]),
                0,
            ),
            ..Default::default()
        }],
        output: Vec::new(),
        special_transaction_payload: None,
    };
    let txid = tx.txid();

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .record_dashpay_payment(
                txid.to_string(),
                PaymentEntry::new_sent(contact, 100_000, Some("lunch".into())),
                &p,
            )
            .unwrap();
    }

    // A block confirms the transaction; the wallet already knew it from
    // the mempool, so it rides `BlockProcessed.updated`.
    let confirmed = TransactionRecord::new(
        tx,
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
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
        account_balances: std::collections::BTreeMap::new(),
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

    // Read the entry under a short-lived read lock so the re-fire below
    // can take the write lock.
    async fn read_status(
        iw: &IdentityWallet<SpvBroadcaster>,
        wallet_id: &WalletId,
        owner: &Identifier,
        txid: &str,
    ) -> PaymentEntry {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(wallet_id).unwrap();
        info.identity_manager
            .managed_identity(owner)
            .unwrap()
            .dashpay()
            .payments
            .get(txid)
            .cloned()
            .expect("entry present under the sent txid")
    }

    let entry = read_status(iw, &wallet_id, &owner, &txid.to_string()).await;
    assert_eq!(entry.status, PaymentStatus::Confirmed);
    assert_eq!(entry.memo.as_deref(), Some("lunch"));

    // Idempotent: a repeated block-processing round for the same txid
    // changes nothing (the transition table has no `Confirmed` + final
    // edge, so no row is even emitted).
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
    let matured_tx = Transaction {
        version: 2,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: dashcore::OutPoint::new(
                dashcore::Txid::from_byte_array([0xC0; 32]),
                0,
            ),
            ..Default::default()
        }],
        output: Vec::new(),
        special_transaction_payload: None,
    };
    let matured_txid = matured_tx.txid();
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .record_dashpay_payment(
                matured_txid.to_string(),
                PaymentEntry::new_sent(contact, 7_000, None),
                &p,
            )
            .unwrap();
    }
    let matured_record = TransactionRecord::new(
        matured_tx,
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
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
        account_balances: std::collections::BTreeMap::new(),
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
    use dashcore::ephemerealdata::instant_lock::InstantLock;
    use key_wallet::WalletCoreBalance;
    use key_wallet_manager::WalletEvent;

    use crate::wallet::identity::types::dashpay::payment::{PaymentEntry, PaymentStatus};

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    let txid = dashcore::Txid::from([0x5f; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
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
        account_balances: std::collections::BTreeMap::new(),
    };
    sent_payment_verdicts(&iw.core.wallet_manager, &event).await;

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    let entry = info
        .identity_manager
        .managed_identity(&owner)
        .unwrap()
        .dashpay()
        .payments
        .get(&txid.to_string())
        .cloned()
        .expect("entry present under the sent txid");
    assert_eq!(entry.status, PaymentStatus::Confirmed);
}

#[tokio::test]
async fn instant_send_context_record_confirms_sent_payment() {
    use dashcore::blockdata::transaction::Transaction;
    use dashcore::ephemerealdata::instant_lock::InstantLock;
    use dashcore::TxIn;
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::account::AccountType;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};
    use key_wallet::WalletCoreBalance;
    use key_wallet_manager::WalletEvent;

    use crate::wallet::identity::types::dashpay::payment::{PaymentEntry, PaymentStatus};

    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

    let tx = Transaction {
        version: 2,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: dashcore::OutPoint::new(dashcore::Txid::from([0x5e; 32]), 0),
            ..Default::default()
        }],
        output: Vec::new(),
        special_transaction_payload: None,
    };
    let txid = tx.txid();
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .record_dashpay_payment(
                txid.to_string(),
                PaymentEntry::new_sent(contact, 50_000, None),
                &p,
            )
            .unwrap();
    }

    let record = TransactionRecord::new(
        tx,
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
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
        account_balances: std::collections::BTreeMap::new(),
        addresses_derived: Vec::new(),
        locked_outpoints: Vec::new(),
    };
    sent_payment_verdicts(&iw.core.wallet_manager, &event).await;

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    assert_eq!(
        info.identity_manager
            .managed_identity(&owner)
            .expect("managed")
            .dashpay()
            .payments
            .get(&txid.to_string())
            .expect("entry")
            .status,
        PaymentStatus::Confirmed
    );
}

#[tokio::test]
async fn reconcile_sent_payments_confirms_from_persisted_record() {
    use dashcore::blockdata::transaction::Transaction;
    use dashcore::BlockHash;
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::account::AccountType;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};

    use crate::wallet::identity::types::dashpay::payment::{PaymentEntry, PaymentStatus};

    // A persisted core tx record carrying only `txid` + `context` (the
    // contract `get_core_tx_record` guarantees).
    fn tx_record(txid: dashcore::Txid, context: TransactionContext) -> TransactionRecord {
        let tx = Transaction {
            version: 2,
            lock_time: 0,
            input: Vec::new(),
            output: Vec::new(),
            special_transaction_payload: None,
        };
        let mut record = TransactionRecord::new(
            tx,
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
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
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

    let mined_txid = dashcore::Txid::from([0x21; 32]);
    let mempool_txid = dashcore::Txid::from([0x22; 32]);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
        let managed = info.identity_manager.managed_identity_mut(&owner).unwrap();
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

    let n = iw.dashpay().reconcile_sent_payments().await.unwrap();
    assert_eq!(n, 1);

    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let managed = info.identity_manager.managed_identity(&owner).unwrap();
        assert_eq!(
            managed
                .dashpay()
                .payments
                .get(&mined_txid.to_string())
                .expect("mined entry")
                .status,
            PaymentStatus::Confirmed
        );
        assert_eq!(
            managed
                .dashpay()
                .payments
                .get(&mempool_txid.to_string())
                .expect("mempool entry")
                .status,
            PaymentStatus::Pending
        );
    }

    // Idempotent: a second pass confirms nothing new (the mined entry
    // is already Confirmed, the mempool one is still not final).
    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments()
            .await
            .expect("second pass"),
        0
    );

    *persister.read_error_kind.lock().unwrap() = Some(PersistenceErrorKind::Transient);
    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments()
            .await
            .expect("transient read failure must wait for the next sweep"),
        0
    );

    *persister.read_error_kind.lock().unwrap() = Some(PersistenceErrorKind::Fatal);
    let err = iw
        .dashpay()
        .reconcile_sent_payments()
        .await
        .expect_err("permanent read failure must abort the reconcile sweep");
    std::assert_matches!(
        err,
        PlatformWalletError::PersisterLoad(ref source) if !source.is_transient());
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_rebuilds_and_is_idempotent() {
    use dashcore::BlockHash;
    use key_wallet::managed_account::transaction_record::OutputRole;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    use crate::wallet::identity::types::dashpay::payment::PaymentStatus;

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
    }

    let contact_addresses = install_external_account(&manager, wallet_id, owner, contact).await;
    assert!(contact_addresses.len() >= 2);
    let change_address = first_standard_wallet_address(&manager, wallet_id).await;

    let record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(123, BlockHash::all_zeros(), 0)),
        vec![
            (contact_addresses[0].clone(), 25_000, OutputRole::Sent),
            (change_address, 90_000, OutputRole::Change),
            (contact_addresses[1].clone(), 10_000, OutputRole::Sent),
        ],
    );
    let txid = record.txid;
    persister.records.lock().unwrap().insert(txid, record);

    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("reconcile"),
        1
    );

    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let entry = info
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
            .dashpay()
            .payments
            .get(&txid.to_string())
            .cloned()
            .unwrap();
        assert_eq!(entry.amount_duffs, 35_000);
        assert_eq!(entry.status, PaymentStatus::Confirmed);
    }

    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("second pass"),
        0
    );
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_surfaces_permanent_read_failures() {
    use dashcore::BlockHash;
    use key_wallet::managed_account::transaction_record::OutputRole;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
    }
    let contact_addresses = install_external_account(&manager, wallet_id, owner, contact).await;
    let change_address = first_standard_wallet_address(&manager, wallet_id).await;
    let record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(123, BlockHash::all_zeros(), 0)),
        vec![
            (contact_addresses[0].clone(), 25_000, OutputRole::Sent),
            (change_address, 90_000, OutputRole::Change),
        ],
    );
    persister
        .records
        .lock()
        .unwrap()
        .insert(record.txid, record);

    // Transient: the sweep defers, exactly as before.
    *persister.read_error_kind.lock().unwrap() = Some(PersistenceErrorKind::Transient);
    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("a transient read failure must wait for the next sweep"),
        0
    );

    // Permanent: the sweep reports it as a failed read.
    *persister.read_error_kind.lock().unwrap() = Some(PersistenceErrorKind::Fatal);
    let err = iw
        .dashpay()
        .reconcile_sent_payments_from_tx_history()
        .await
        .expect_err("a permanent read failure must surface, not loop forever");
    std::assert_matches!(
            err,
            PlatformWalletError::PersisterLoad(ref source) if !source.is_transient(),
        "expected a permanent PersisterLoad, got {err:?}");
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_reconstructs_around_an_unreadable_record() {
    use dashcore::BlockHash;
    use key_wallet::managed_account::transaction_record::OutputRole;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
    }
    let contact_addresses = install_external_account(&manager, wallet_id, owner, contact).await;
    let change_address = first_standard_wallet_address(&manager, wallet_id).await;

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
        let mut records = persister.records.lock().unwrap();
        records.insert(readable_txid, readable);
        records.insert(corrupt_txid, corrupt);
    }
    persister
        .permanently_unreadable
        .lock()
        .unwrap()
        .insert(corrupt_txid);

    let err = iw
        .dashpay()
        .reconcile_sent_payments_from_tx_history()
        .await
        .expect_err("a permanent read failure must still be reported");
    std::assert_matches!(
            err,
            PlatformWalletError::PersisterLoad(ref source) if !source.is_transient(),
        "expected a permanent PersisterLoad, got {err:?}");

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    let payments = &info
        .identity_manager
        .managed_identity(&owner)
        .unwrap()
        .dashpay()
        .payments;
    assert!(payments.contains_key(&readable_txid.to_string()));
    assert!(!payments.contains_key(&corrupt_txid.to_string()));
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_does_not_overwrite_existing_entry() {
    use dashcore::BlockHash;
    use key_wallet::managed_account::transaction_record::OutputRole;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    use crate::wallet::identity::types::dashpay::payment::{PaymentEntry, PaymentStatus};

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
    }

    let contact_address = install_external_account(&manager, wallet_id, owner, contact)
        .await
        .remove(0);
    let record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(55, BlockHash::all_zeros(), 0)),
        vec![(contact_address, 50_000, OutputRole::Sent)],
    );
    let txid = record.txid;
    persister.records.lock().unwrap().insert(txid, record);

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .record_dashpay_payment(
                txid.to_string(),
                PaymentEntry::new_received(contact, 7_500, Some("keep me".into())),
                &p,
            )
            .unwrap();
    }

    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("reconcile"),
        0
    );

    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let entry = info
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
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
    use dashcore::BlockHash;
    use key_wallet::managed_account::transaction_record::OutputRole;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    use crate::wallet::identity::types::dashpay::payment::PaymentDirection;

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
    }

    let contact_address = install_external_account(&manager, wallet_id, owner, contact)
        .await
        .remove(0);
    let mut record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(77, BlockHash::all_zeros(), 0)),
        vec![(contact_address, 250_000, OutputRole::Sent)],
    );
    // Exactly what the FFI returns: scripts on the decoded transaction,
    // nothing in the details vec.
    record.output_details.clear();
    let txid = record.txid;
    persister.records.lock().unwrap().insert(txid, record);

    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("reconcile"),
        1
    );

    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let entry = info
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
            .dashpay()
            .payments
            .get(&txid.to_string())
            .cloned()
            .unwrap();
        assert_eq!(entry.direction, PaymentDirection::Sent);
        assert_eq!(entry.amount_duffs, 250_000);
        assert_eq!(entry.counterparty_id, contact);
    }
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_reconstructs_for_contact_with_received_history() {
    use dashcore::BlockHash;
    use key_wallet::managed_account::transaction_record::OutputRole;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    use crate::wallet::identity::types::dashpay::payment::{
        PaymentDirection, PaymentEntry, PaymentStatus,
    };

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
    }

    let contact_address = install_external_account(&manager, wallet_id, owner, contact)
        .await
        .remove(0);
    let record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(55, BlockHash::all_zeros(), 0)),
        vec![(contact_address, 50_000, OutputRole::Sent)],
    );
    let sent_txid = record.txid;
    persister.records.lock().unwrap().insert(sent_txid, record);

    // An unrelated incoming payment from the same contact, as the incoming
    // reconcile would have left it — a different txid, so the per-txid
    // dedup guard is not what is under test here.
    let received_txid = "11".repeat(32);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .record_dashpay_payment(
                received_txid.clone(),
                PaymentEntry::new_received(contact, 7_500, None),
                &p,
            )
            .unwrap();
    }

    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("reconcile"),
        1
    );

    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let payments = &info
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
            .dashpay()
            .payments;
        let entry = payments.get(&sent_txid.to_string()).unwrap();
        assert_eq!(entry.direction, PaymentDirection::Sent);
        assert_eq!(entry.amount_duffs, 50_000);
        assert_eq!(entry.status, PaymentStatus::Confirmed);
        // The incoming entry is untouched.
        let received = payments.get(&received_txid).unwrap();
        assert_eq!(received.direction, PaymentDirection::Received);
        assert_eq!(received.amount_duffs, 7_500);
    }
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_keeps_mempool_entries_pending() {
    use key_wallet::managed_account::transaction_record::OutputRole;
    use key_wallet::transaction_checking::TransactionContext;

    use crate::wallet::identity::types::dashpay::payment::PaymentStatus;

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
    }

    let contact_address = install_external_account(&manager, wallet_id, owner, contact)
        .await
        .remove(0);
    let record = tx_record_with_outputs(
        TransactionContext::Mempool,
        vec![(contact_address, 11_000, OutputRole::Sent)],
    );
    let txid = record.txid;
    persister.records.lock().unwrap().insert(txid, record);

    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("reconcile"),
        1
    );

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    assert_eq!(
        info.identity_manager
            .managed_identity(&owner)
            .expect("managed")
            .dashpay()
            .payments
            .get(&txid.to_string())
            .expect("entry")
            .status,
        PaymentStatus::Pending
    );
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_retries_after_empty_enumeration() {
    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
    }

    let _ = install_external_account(&manager, wallet_id, owner, contact).await;

    for pass in 1..=2 {
        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("reconcile"),
            0,
            "an empty tx history should produce no reconstructed payments (pass {pass})"
        );
    }
    assert_eq!(*persister.list_wallet_core_txids_calls.lock().unwrap(), 2);
    assert_eq!(*persister.get_core_tx_record_calls.lock().unwrap(), 0);
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_crosses_a_full_unused_gap() {
    use dashcore::BlockHash;
    use key_wallet::managed_account::transaction_record::OutputRole;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
    }

    let _ = install_external_account(&manager, wallet_id, owner, contact).await;

    // An address a full gap limit past the materialized frontier, with
    // NOTHING paid in between — the hole a run of failed builds leaves.
    let (beyond_gap, materialized_max) = {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        };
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
        let key_source = key_wallet::KeySource::Public(test_receiving_xpub(&owner, &contact));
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
    persister.records.lock().unwrap().insert(txid, record);

    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("reconcile"),
        1,
        "a payment past a full unused gap (materialized up to {materialized_max}) must still be found"
    );
    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        assert_eq!(
            info.identity_manager
                .managed_identity(&owner)
                .expect("managed")
                .dashpay()
                .payments
                .get(&txid.to_string())
                .expect("reconstructed entry")
                .amount_duffs,
            60_000
        );
    }
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_resweeps_when_the_table_changes() {
    use dashcore::BlockHash;
    use key_wallet::managed_account::transaction_record::OutputRole;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
    }

    let addresses = install_external_account(&manager, wallet_id, owner, contact).await;
    let own_address = first_standard_wallet_address(&manager, wallet_id).await;

    // First pass: one unrelated transaction exists, so the scan is
    // conclusive for the table it enumerated and stamps its digest.
    let unrelated = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(10, BlockHash::all_zeros(), 0)),
        vec![(own_address, 1_000, OutputRole::Sent)],
    );
    persister
        .records
        .lock()
        .unwrap()
        .insert(unrelated.txid, unrelated);
    iw.dashpay()
        .reconcile_sent_payments_from_tx_history()
        .await
        .unwrap();
    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        assert!(info
            .identity_manager
            .managed_identity(&owner)
            .expect("managed")
            .dashpay()
            .sent_payment_reconcile_swept_table
            .contains_key(&contact));
    }

    // A payment row lands AFTER the certified pass — a rescan backfill
    // delivering history, or the wallet-event adapter committing
    // asynchronously. No chain-height advance is involved: the row's
    // arrival alone changes the table digest, so the very next sweep
    // recovers it. (The prior height-stamped guard ignored rows like
    // this until another block happened to arrive.)
    let late = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(700, BlockHash::all_zeros(), 0)),
        vec![(addresses[0].clone(), 40_000, OutputRole::Sent)],
    );
    let late_txid = late.txid;
    persister.records.lock().unwrap().insert(late_txid, late);
    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("sweep after a new row"),
        1
    );
    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        assert!(info
            .identity_manager
            .managed_identity(&owner)
            .expect("managed")
            .dashpay()
            .payments
            .contains_key(&late_txid.to_string()));
    }

    // Unchanged table: the new stamp holds — one enumeration, no record
    // reads, nothing recorded.
    let reads_before = *persister.get_core_tx_record_calls.lock().unwrap();
    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("sweep on the unchanged table"),
        0
    );
    assert_eq!(
        *persister.get_core_tx_record_calls.lock().unwrap(),
        reads_before
    );
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_skips_repeat_sweeps_after_a_real_scan() {
    use dashcore::BlockHash;
    use key_wallet::managed_account::transaction_record::OutputRole;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
    }

    let _ = install_external_account(&manager, wallet_id, owner, contact).await;

    // A transaction that pays someone else: the enumeration is non-empty,
    // so the scan is conclusive even though it reconstructs nothing.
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
    persister
        .records
        .lock()
        .unwrap()
        .insert(record.txid, record);

    for pass in 1..=2 {
        assert_eq!(
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("reconcile"),
            0,
            "nothing pays this contact (pass {pass})"
        );
    }
    assert_eq!(*persister.list_wallet_core_txids_calls.lock().unwrap(), 2);
    assert_eq!(*persister.get_core_tx_record_calls.lock().unwrap(), 1);
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_retries_failed_write_after_sibling_success() {
    use dashcore::BlockHash;
    use key_wallet::managed_account::transaction_record::OutputRole;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
    }

    let contact_addresses = install_external_account(&manager, wallet_id, owner, contact).await;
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
        let mut recs = persister.records.lock().unwrap();
        recs.insert(txid_a, record_a);
        recs.insert(txid_b, record_b);
    }

    // First sweep: one write lands, the second fails.
    *persister.allow_stores_then_fail.lock().unwrap() = Some(1);
    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("first sweep"),
        1
    );

    // Second sweep, persistence healthy again: the stranded payment must
    // be recorded even though the contact already has a `Sent` entry.
    *persister.allow_stores_then_fail.lock().unwrap() = None;
    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("second sweep"),
        1
    );

    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let payments = &info
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
            .dashpay()
            .payments;
        assert!(payments.contains_key(&txid_a.to_string()));
        assert!(payments.contains_key(&txid_b.to_string()));
    }

    // Both recorded → the digest is stamped; an unchanged table costs
    // later sweeps one enumeration and zero record reads.
    let reads_after_success = *persister.get_core_tx_record_calls.lock().unwrap();
    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("third sweep"),
        0
    );
    assert_eq!(
        *persister.get_core_tx_record_calls.lock().unwrap(),
        reads_after_success
    );
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_retries_when_listed_record_is_unavailable() {
    use dashcore::BlockHash;
    use key_wallet::managed_account::transaction_record::OutputRole;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
    }

    let contact_addresses = install_external_account(&manager, wallet_id, owner, contact).await;
    let available = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(77, BlockHash::all_zeros(), 0)),
        vec![(contact_addresses[0].clone(), 25_000, OutputRole::Sent)],
    );
    let available_txid = available.txid;
    persister
        .records
        .lock()
        .unwrap()
        .insert(available_txid, available);
    let ghost_txid = dashcore::Txid::from([0x42; 32]);
    persister
        .listed_but_unavailable
        .lock()
        .unwrap()
        .insert(ghost_txid);

    // First sweep records what it can read but must NOT stamp the guard:
    // one listed wallet-funded record was unavailable.
    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("first sweep"),
        1
    );

    // The record becomes readable (e.g. the InstantSend row mined) and
    // turns out to pay the contact too — the retry must pick it up.
    persister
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
    persister.records.lock().unwrap().insert(ghost_txid, late);
    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("second sweep"),
        1
    );

    // Now conclusive: the digest is stamped and record reads stop while
    // the table stays unchanged.
    let reads_after_success = *persister.get_core_tx_record_calls.lock().unwrap();
    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("third sweep"),
        0
    );
    assert_eq!(
        *persister.get_core_tx_record_calls.lock().unwrap(),
        reads_after_success
    );
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_finds_payments_past_initial_gap_window() {
    use dashcore::BlockHash;
    use key_wallet::managed_account::address_pool::KeySource;
    use key_wallet::managed_account::transaction_record::OutputRole;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
    }

    let _ = install_external_account(&manager, wallet_id, owner, contact).await;

    // Derive addresses past the resident window from the same xpub the
    // account was installed with, exactly like a live wallet whose sends
    // consumed the early indices before the restore.
    let (near_address, far_address, far_index) = {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner.to_buffer(),
            friend_identity_id: contact.to_buffer(),
        };
        let pools = info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .get(&key)
            .unwrap()
            .managed_account_type()
            .address_pools();
        let pool = (*pools.first().unwrap()).clone();
        let near_index = pool
            .highest_generated()
            .expect("resident pool has a generated window");
        let far_index = near_index + pool.gap_limit();
        let mut extended = pool;
        let key_source = KeySource::Public(test_receiving_xpub(&owner, &contact));
        extended
            .generate_addresses(extended.gap_limit() + 1, &key_source)
            .expect("extend clone past the resident window");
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
        let mut recs = persister.records.lock().unwrap();
        recs.insert(near_record.txid, near_record);
        recs.insert(far_txid, far_record);
    }

    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("reconcile"),
        2,
        "the payment at derivation index {far_index} must be found by the range walk"
    );
    let wm = iw.core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    assert_eq!(
        info.identity_manager
            .managed_identity(&owner)
            .expect("managed")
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
    use dashcore::BlockHash;
    use key_wallet::managed_account::transaction_record::OutputRole;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
    }

    let contact_address = install_external_account(&manager, wallet_id, owner, contact)
        .await
        .remove(0);
    let record = tx_record_with_outputs(
        TransactionContext::InBlock(BlockInfo::new(300, BlockHash::all_zeros(), 0)),
        vec![(contact_address, 40_000, OutputRole::Sent)],
    );
    let txid = record.txid;
    persister.records.lock().unwrap().insert(txid, record);
    persister.not_wallet_funded.lock().unwrap().insert(txid);

    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("reconcile"),
        0
    );
    assert_eq!(*persister.get_core_tx_record_calls.lock().unwrap(), 0);
    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        assert!(info
            .identity_manager
            .managed_identity(&owner)
            .expect("managed")
            .dashpay()
            .payments
            .is_empty());
    }

    // Skipping unfunded transactions is conclusive — steady state holds.
    assert_eq!(
        iw.dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .expect("second sweep"),
        0
    );
    assert_eq!(*persister.get_core_tx_record_calls.lock().unwrap(), 0);
}

#[tokio::test]
async fn reconcile_sent_payments_from_tx_history_skips_backends_without_enumeration() {
    use dashcore::BlockHash;
    use key_wallet::managed_account::transaction_record::OutputRole;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

    let persister = Arc::new(RecordStorePersister::default());
    *persister.enumeration_unsupported.lock().unwrap() = true;
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
            .unwrap();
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
            iw.dashpay()
                .reconcile_sent_payments_from_tx_history()
                .await
                .expect("reconcile"),
            0,
            "an enumeration-less backend must reconstruct nothing (pass {pass})"
        );
    }
    assert_eq!(*persister.get_core_tx_record_calls.lock().unwrap(), 0);
    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        assert!(info
            .identity_manager
            .managed_identity(&owner)
            .expect("managed")
            .dashpay()
            .payments
            .is_empty());
    }
}

#[tokio::test]
async fn register_external_with_precomputed_shared_key_builds_account() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();

    let owner_id = Identifier::from([0x11; 32]);
    let contact_id = Identifier::from([0x22; 32]);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&owner_id)
            .unwrap()
            .apply_incoming_contact_request(ContactRequest::new(
                contact_id,
                owner_id,
                0,
                0,
                0,
                vec![0; 96],
                300,
                0,
            ));
        // Our own outgoing request is rotated and older. It exposes OUR
        // receiving xpub, not the contact's, so it must not pull the
        // external account's checkpoint down to wallet birth.
        info.identity_manager
            .managed_identity_mut(&owner_id)
            .unwrap()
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

    // A real 69-byte compact xpub encrypted under a known shared key — the
    // wire shape a contact would have sent us.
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
        .expect("register external with a signer-derived shared key");
    assert_eq!(
        registration,
        crate::wallet::identity::network::contacts::ExternalAccountRegistration::Built
    );

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    assert_eq!(info.account_generation(), 0);
    assert_eq!(info.synced_height(), 1_000);
    use key_wallet::account::account_collection::DashpayAccountKey;
    let key = DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: owner_id.to_buffer(),
        friend_identity_id: contact_id.to_buffer(),
    };
    assert!(info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .contains_key(&key));
}

#[tokio::test]
async fn should_not_rewind_or_invalidate_scan_when_contact_rotation_rebuilds_external_account() {
    use key_wallet::account::account_collection::DashpayAccountKey;

    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    let owner_id = Identifier::from([0x11; 32]);
    let contact_id = Identifier::from([0x22; 32]);
    let outgoing = ContactRequest::new(owner_id, contact_id, 0, 0, 0, vec![0; 96], 100, 0);
    let incoming = ContactRequest::new(contact_id, owner_id, 0, 0, 0, vec![0; 96], 100, 0);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&owner_id)
            .unwrap()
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
        wm.get_wallet_info(&wallet_id).unwrap().account_generation()
    };

    // The contact rotates (version bits set, like a DIP-15 re-key), and
    // the sweep tears the stale external account down for a rebuild.
    {
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        let mut wm = iw.core.wallet_manager.write().await;
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
        let rekeyed = info
            .identity_manager
            .managed_identity_mut(&owner_id)
            .unwrap()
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
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner_id.to_buffer(),
            friend_identity_id: contact_id.to_buffer(),
        };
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
        .expect("rebuild external account after rotation");
    assert_eq!(
        registration,
        crate::wallet::identity::network::contacts::ExternalAccountRegistration::Built
    );

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    assert_eq!(info.synced_height(), 1_000);
    assert_eq!(info.account_generation(), generation_before);
}

/// Build a wallet with one owner identity (`[0x11;32]`) and one established
/// contact (`[0x22;32]`) whose incoming / outgoing requests carry the given
/// already-encrypted account-label ciphertexts. Returns the manager + the
/// owner/contact ids; the caller fetches the wallet to drive the helper.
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
    let owner = Identifier::from([0x11; 32]);
    let contact = Identifier::from([0x22; 32]);
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let mut wm = iw.core.wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
    info.identity_manager
        .add_identity(bare_identity([0x11; 32]), 0, wallet_id, &p)
        .unwrap();
    let mut outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 200, 0);
    outgoing.encrypted_account_label = outgoing_label;
    let mut incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], 100, 0);
    incoming.encrypted_account_label = incoming_label;
    info.identity_manager
        .managed_identity_mut(&owner)
        .unwrap()
        .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
    drop(wm);

    (manager, wallet_id, owner, contact)
}

/// Read back the stored `contact_account_label` for the test contact.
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

/// DIP-15 §8.5 receive-side surfacing: the contact's `encryptedAccountLabel`
#[tokio::test]
async fn store_contact_account_label_surfaces_incoming_label() {
    let shared = [0x55u8; 32];
    let iv = [0x11u8; 16];
    let ct = platform_encryption::encrypt_account_label(&shared, &iv, "Main wallet");
    let (manager, wallet_id, owner, contact) = wallet_with_labeled_contact(Some(ct), None).await;

    let drive = || async {
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        wallet
            .identity()
            .dashpay()
            .store_contact_account_label(&owner, &contact, &shared)
            .await;
    };
    drive().await;
    assert_eq!(
        stored_label(&manager, &wallet_id, &owner, &contact).await,
        Some("Main wallet".to_string())
    );
    // Idempotent: a second pass yields the same value, no panic.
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

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    wallet
        .identity()
        .dashpay()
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

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    wallet
        .identity()
        .dashpay()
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
    // 50 bytes = 16-byte IV + 34-byte body (not block-aligned) → decrypt errors.
    let (manager, wallet_id, owner, contact) =
        wallet_with_labeled_contact(Some(vec![0u8; 50]), None).await;

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    wallet
        .identity()
        .dashpay()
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
    // Decrypts cleanly to a string carrying a control character (bell).
    let ct = platform_encryption::encrypt_account_label(&shared, &iv, "bad\u{07}label");
    let (manager, wallet_id, owner, contact) = wallet_with_labeled_contact(Some(ct), None).await;

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    wallet
        .identity()
        .dashpay()
        .store_contact_account_label(&owner, &contact, &shared)
        .await;

    assert_eq!(
        stored_label(&manager, &wallet_id, &owner, &contact).await,
        None
    );
}

/// A valid raw Orchard address.
fn orchard_address(seed: u8) -> [u8; 43] {
    use orchard::keys::{FullViewingKey, Scope, SpendingKey};

    let spending_key = SpendingKey::from_bytes([seed; 32]).unwrap();
    FullViewingKey::from(&spending_key)
        .address_at(0u32, Scope::External)
        .to_raw_address_bytes()
}

/// The wallet of `wallet_with_labeled_contact`, its contact's requests
/// carrying the given `encryptedShieldedAddress` values instead of labels.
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
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let iw = wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let established = wm
            .get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .established_contact_mut(&contact)
            .unwrap();
        established.incoming_request.encrypted_shielded_address = incoming;
        established.outgoing_request.encrypted_shielded_address = outgoing;
    }
    (manager, wallet_id, owner, contact)
}

/// Read back the stored `contact_shielded_address` for the test contact.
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
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        wallet
            .identity()
            .dashpay()
            .store_contact_shielded_address(&owner, &contact, &[0u8; 96], &shared)
            .await;
    };
    drive().await;
    assert_eq!(
        stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
        Some(address)
    );
    // A second pass changes nothing.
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

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    wallet
        .identity()
        .dashpay()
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

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    wallet
        .identity()
        .dashpay()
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
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let dashpay = wallet.identity().dashpay();

    // Built from another request than the live one: nothing is read.
    dashpay
        .store_contact_shielded_address(&owner, &contact, &[0x99u8; 96], &shared)
        .await;
    assert_eq!(
        stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
        None
    );

    // And an address the live request gave is not cleared by it.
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

/// A wallet with an established contact whose incoming request carries a
/// real encrypted xpub and the given `encryptedShieldedAddress`, and no
/// outbound account yet.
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
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0x01; 32]);
    let payload = encrypted_contact_xpub(&owner, &contact, shared_key);
    {
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(bare_identity(owner.to_buffer()), 0, wallet_id, &p)
            .unwrap();
        let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
        let mut incoming = ContactRequest::new(contact, owner, 0, 0, 8, payload.clone(), 100, 0);
        incoming.encrypted_shielded_address = Some(shielded_address_field);
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
    }
    (manager, persister, wallet_id, owner, contact, payload)
}

#[tokio::test]
async fn should_store_the_shielded_address_in_the_round_that_stores_the_account() {
    use crate::wallet::identity::network::contacts::ExternalAccountRegistration;

    let shared = [0x55u8; 32];
    let address = orchard_address(7);
    let field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &address);
    let (manager, persister, wallet_id, owner, contact, payload) =
        wallet_with_contact_awaiting_its_account(&shared, field.to_vec()).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();

    persister.stores.lock().unwrap().clear();
    let registration = wallet
        .identity()
        .dashpay()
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
            .expect("the contact rides the account's round");
        assert_eq!(stored.contact_shielded_address, Some(address));
    }
    assert_eq!(
        stored_shielded_address(&manager, &wallet_id, &owner, &contact).await,
        Some(address)
    );
}

#[tokio::test]
async fn should_read_the_shielded_address_again_when_the_account_round_is_retried() {
    use crate::wallet::identity::network::contacts::ExternalAccountRegistration;
    use key_wallet::account::account_collection::DashpayAccountKey;

    let shared = [0x55u8; 32];
    let address = orchard_address(7);
    let field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &address);
    let (manager, persister, wallet_id, owner, contact, payload) =
        wallet_with_contact_awaiting_its_account(&shared, field.to_vec()).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let register = || async {
        wallet
            .identity()
            .dashpay()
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
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        assert!(!info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .contains_key(&DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner.to_buffer(),
                friend_identity_id: contact.to_buffer(),
            }));
    }

    *persister.fail_stores.lock().unwrap() = false;
    assert_eq!(
        register().await.expect("register"),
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
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();

    let owner = Identifier::from([0x11; 32]);
    let contact = Identifier::from([0x22; 32]);

    // A valid ExtendedPubKey to supply as the signer would.
    let supplied_xpub = test_receiving_xpub(&owner, &contact);

    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, supplied_xpub)
        .await
        .expect("register receiving account with a precomputed xpub");

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    use key_wallet::account::account_collection::DashpayAccountKey;
    let key = DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: owner.to_buffer(),
        friend_identity_id: contact.to_buffer(),
    };
    assert!(info
        .core_wallet
        .accounts
        .dashpay_receival_accounts
        .contains_key(&key));
}

#[tokio::test]
async fn drain_completes_register_receiving_and_clears_queue() {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

    let (manager, persister, wallet_id) = make_watch_only_wallet().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();

    let owner = Identifier::from([0x11; 32]);
    let contact = Identifier::from([0x22; 32]);

    // The signer's seed (the faithful test stand-in derives from it).
    let seed = {
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
        mnemonic.to_seed("")
    };

    // Register the owner, then enqueue a RegisterReceiving op (as the
    // seedless sweep would) onto its per-identity queue.
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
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
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    assert!(info
        .identity_manager
        .managed_identity(&owner)
        .expect("owner resident")
        .dashpay()
        .pending_contact_crypto
        .is_empty());
    use key_wallet::account::account_collection::DashpayAccountKey;
    let key = DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: owner.to_buffer(),
        friend_identity_id: contact.to_buffer(),
    };
    assert!(info
        .core_wallet
        .accounts
        .dashpay_receival_accounts
        .contains_key(&key));
}

#[tokio::test]
async fn pending_contact_crypto_count_method_spans_both_identity_buckets() {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};

    let (manager, persister, wallet_id) = make_watch_only_wallet().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();

    let owned = Identifier::from([0x41; 32]);
    let watched = Identifier::from([0x42; 32]);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        // Owned identity with a RegisterReceiving op.
        info.identity_manager
            .add_identity(
                bare_identity([0x41; 32]),
                0,
                wallet_id,
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&owned)
            .unwrap()
            .dashpay_pending_contact_crypto_mut()
            .push(PendingContactCrypto {
                owner_identity_id: owned,
                contact_id: Identifier::from([0x01; 32]),
                op: PendingContactCryptoOp::RegisterReceiving,
                enqueued_at_ms: 0,
            });
        // OUT-OF-WALLET identity with an AutoAccept op — the case an
        // owned-bucket-only count would silently miss.
        info.identity_manager
            .add_out_of_wallet_identity(
                bare_identity([0x42; 32]),
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&watched)
            .unwrap()
            .dashpay_pending_contact_crypto_mut()
            .push(PendingContactCrypto {
                owner_identity_id: watched,
                contact_id: Identifier::from([0x02; 32]),
                op: PendingContactCryptoOp::AutoAccept,
                enqueued_at_ms: 0,
            });
    }

    assert_eq!(iw.dashpay().pending_contact_crypto_count().await, 2);
}

#[tokio::test]
async fn drain_processes_out_of_wallet_identity_queue() {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

    let (manager, persister, wallet_id) = make_watch_only_wallet().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();

    let watched = Identifier::from([0x42; 32]);
    let contact = Identifier::from([0x22; 32]);
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_out_of_wallet_identity(
                bare_identity([0x42; 32]),
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&watched)
            .unwrap()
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
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    assert!(info
        .identity_manager
        .managed_identity(&watched)
        .expect("watched resident")
        .dashpay()
        .pending_contact_crypto
        .is_empty());
}

#[tokio::test]
async fn unaccepted_recipient_purpose_never_fetches_and_stays_recoverable() {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel};

    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    // Our key at the referenced index: valid ECDSA, but a purpose the
    // receive-side policy does not accept — a purpose-only rejection.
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
    let our_identity = Identity::V0(IdentityV0 {
        id: owner,
        public_keys: [(0u32, our_key)].into_iter().collect(),
        balance: 0,
        revision: 0,
    });

    // The contact identity the drain WOULD fetch: its key at the sender
    // index is BLS, a permanent fault. Configured on the mock so that a
    // fetch, if it happened, would succeed and escalate the verdict to
    // "broken". (A keyless contact would not work as the discriminator —
    // an absent key is retryable by design.)
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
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
        .expect("set the contact-identity fetch expectation");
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
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap()
        .wallet_id();
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(our_identity, 0, wallet_id, &p)
            .unwrap();
        let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 0, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], 0, 0);
        let managed = info.identity_manager.managed_identity_mut(&owner).unwrap();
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
    let managed = wm
        .get_wallet_info(&wallet_id)
        .unwrap()
        .identity_manager
        .managed_identity(&owner)
        .unwrap();
    assert_eq!(managed.dashpay().pending_contact_crypto.len(), 1);
    assert!(
        !managed
            .dashpay()
            .established_contacts()
            .get(&contact)
            .expect("contact resident")
            .payment_channel_broken
    );
}

#[tokio::test]
async fn drain_decides_our_own_key_fault_without_fetching_the_contact() {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
    use dpp::identity::{KeyType, Purpose};

    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        // Wallet-owned (HD index 0) with a BLS key at index 0: the
        // referenced key exists but its type rules out ECDH permanently.
        info.identity_manager
            .add_identity(
                identity_with_key([0xAA; 32], 0, KeyType::BLS12_381, Purpose::ENCRYPTION),
                0,
                wallet_id,
                &p,
            )
            .unwrap();
        let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 0, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], 0, 0);
        let managed = info.identity_manager.managed_identity_mut(&owner).unwrap();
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
    let managed = wm
        .get_wallet_info(&wallet_id)
        .unwrap()
        .identity_manager
        .managed_identity(&owner)
        .unwrap();
    assert!(
        managed
            .dashpay()
            .established_contacts()
            .get(&contact)
            .expect("contact resident")
            .payment_channel_broken
    );
}

/// DIP-9 auth path, the sender's side by hand from our public key at that
#[tokio::test]
async fn legacy_key_id_and_purpose_survive_the_whole_external_build() {
    use crate::wallet::identity::network::contact_requests::{
        ContactCryptoProvider, SeedCryptoProvider,
    };
    use key_wallet::bip32::KeyDerivationType;

    let (manager, _persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    let owner_id = Identifier::from([0xAA; 32]);
    let contact_id = Identifier::from([0xBB; 32]);

    // The legacy slot: key id 3, the one dashj documents put in
    // `recipientKeyIndex` and that the mint-side policy would refuse.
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

    // The contact's encryption keypair (the "sender" of the request).
    let contact_secret = secp256k1::SecretKey::from_secret_bytes([0x42u8; 32]).unwrap();
    let contact_public = secp256k1::PublicKey::from_secret_key(&contact_secret);

    // Our side, through the production provider.
    let ours = provider
        .ecdh_shared_secret(&path, &contact_public)
        .await
        .unwrap();

    // The sender's side, derived independently from our PUBLIC key at the
    // same path — the direction dashj would compute.
    let our_public = provider.receiving_xpub(&path).await.unwrap().public_key;
    let theirs = platform_encryption::derive_shared_key_ecdh(&contact_secret, &our_public.into());
    assert_eq!(ours.as_slice(), theirs.as_slice());

    // The sender encrypts a real compact xpub to that secret.
    let compact = {
        let w = key_wallet::wallet::Wallet::from_seed_bytes(
            *seed,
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

    // The production registration path: decrypt + parse + register.
    let registration = iw
        .dashpay()
        .register_external_contact_account(&owner_id, &bare_identity([0xBB; 32]), &encrypted, ours)
        .await
        .expect("a legacy-key-id payload must build the external account");
    assert_eq!(
        registration,
        crate::wallet::identity::network::contacts::ExternalAccountRegistration::Built
    );
}

#[tokio::test]
async fn sender_only_legacy_shape_is_not_charged_for_a_decrypt_failure() {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel};

    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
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

    // Our key is DECRYPTION — mint-valid, so the RECIPIENT side needed no
    // widening at all. Only the sender side does.
    let our_identity = Identity::V0(IdentityV0 {
        id: owner,
        public_keys: [(0u32, key_at(0, Purpose::DECRYPTION, 0x24))]
            .into_iter()
            .collect(),
        balance: 0,
        revision: 0,
    });
    let contact_identity = Identity::V0(IdentityV0 {
        id: contact,
        public_keys: [(0u32, key_at(0, Purpose::AUTHENTICATION, 0x42))]
            .into_iter()
            .collect(),
        balance: 0,
        revision: 0,
    });

    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
    sdk.mock()
        .expect_fetch::<Identity, Identifier>(contact, Some(contact_identity))
        .await
        .expect("set the contact-identity fetch expectation");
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
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap()
        .wallet_id();
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(our_identity, 0, wallet_id, &p)
            .unwrap();
        let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 0, 0);
        let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![0u8; 96], 0, 0);
        let managed = info.identity_manager.managed_identity_mut(&owner).unwrap();
        managed.apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        managed
            .dashpay_pending_contact_crypto_mut()
            .push(PendingContactCrypto {
                owner_identity_id: owner,
                contact_id: contact,
                op: PendingContactCryptoOp::RegisterExternal {
                    // Undecryptable under any shared secret — the stand-in
                    // for a dashj/us convention mismatch.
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
    let managed = wm
        .get_wallet_info(&wallet_id)
        .unwrap()
        .identity_manager
        .managed_identity(&owner)
        .unwrap();
    assert!(
        !managed
            .dashpay()
            .established_contacts()
            .get(&contact)
            .expect("contact resident")
            .payment_channel_broken
    );
}

#[tokio::test]
async fn drain_leaves_register_external_it_cannot_complete() {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
    use crate::wallet::identity::network::contact_requests::ContactCryptoProvider;

    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    let owner = Identifier::from([0x11; 32]);
    let contact = Identifier::from([0x22; 32]);

    // Owner is resident but OUT-OF-WALLET (no HD index), so the
    // RegisterExternal drain bails before reaching the fetch, leaving the
    // entry queued.
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_out_of_wallet_identity(
                bare_identity([0x11; 32]),
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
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
        ) -> Result<key_wallet::bip32::ExtendedPubKey, crate::error::PlatformWalletError> {
            Err(crate::error::PlatformWalletError::InvalidIdentityData(
                "unused in this test".to_string(),
            ))
        }
        async fn ecdh_shared_secret(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
            _peer: &secp256k1::PublicKey,
        ) -> Result<zeroize::Zeroizing<[u8; 32]>, crate::error::PlatformWalletError> {
            Ok(zeroize::Zeroizing::new([0u8; 32]))
        }
        async fn export_auto_accept_private_key(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
        ) -> Result<EcdsaSecretKey, crate::error::PlatformWalletError> {
            unimplemented!("auto-accept QR is a send-path method, not exercised by the drain")
        }
        async fn export_invitation_private_key(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
        ) -> Result<EcdsaSecretKey, crate::error::PlatformWalletError> {
            unimplemented!("invitation create is a send-path method, not exercised by the drain")
        }
        async fn account_reference(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
            _compact_xpub: &[u8],
            _account_index: u32,
            _version: u32,
        ) -> Result<u32, crate::error::PlatformWalletError> {
            unimplemented!("accountReference is a send-path method, not exercised by the drain")
        }
        async fn unmask_account_reference(
            &self,
            _path: &key_wallet::bip32::DerivationPath,
            _compact_xpub: &[u8],
            _account_reference: u32,
        ) -> Result<(u32, u32), crate::error::PlatformWalletError> {
            unimplemented!("accountReference is a send-path method, not exercised by the drain")
        }
        async fn contact_info_seal(
            &self,
            _root_path: &key_wallet::bip32::DerivationPath,
            _derivation_index: u32,
            _contact_id: &[u8; 32],
            _private_data_plaintext: &[u8],
            _private_data_iv: &[u8; 16],
        ) -> Result<
            crate::wallet::identity::network::ContactInfoSealed,
            crate::error::PlatformWalletError,
        > {
            unimplemented!("contactInfo is not exercised by this drain test")
        }
        async fn contact_info_open(
            &self,
            _root_path: &key_wallet::bip32::DerivationPath,
            _derivation_index: u32,
            _enc_to_user_id: &[u8; 32],
            _private_data_blob: &[u8],
        ) -> Result<
            crate::wallet::identity::network::ContactInfoOpened,
            crate::error::PlatformWalletError,
        > {
            unimplemented!("contactInfo is not exercised by this drain test")
        }
    }

    let drained = iw
        .dashpay()
        .drain_pending_contact_crypto_until(&UnusedProvider, None)
        .await;
    assert_eq!(drained, 0);
    let wm = iw.core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    assert_eq!(
        info.identity_manager
            .managed_identity(&owner)
            .expect("owner resident")
            .dashpay()
            .pending_contact_crypto
            .len(),
        1
    );
}

#[tokio::test]
async fn contact_info_decrypt_drain_rejects_non_owned_identity() {
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
    let (manager, _persister, wallet_id) = make_watch_only_wallet().await;
    let iw = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = iw.identity();
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let not_ours = Identifier::from([0x99; 32]);
    let err = iw
        .dashpay()
        .drain_contact_info_decrypt(&not_ours, &provider)
        .await
        .expect_err("a non-owned identity must be rejected");
    std::assert_matches!(
        err,
        PlatformWalletError::InvalidIdentityData(_),
        "confused-deputy guard must reject a non-owned identity, got {err:?}"
    );
}

#[tokio::test]
async fn seedless_sweep_enqueues_contact_info_decrypt() {
    use crate::changeset::PendingContactCryptoKind;
    let (manager, persister, wallet_id) = make_watch_only_wallet().await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let owner = Identifier::from([0x11; 32]);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
    }
    let applied = iw.dashpay().sync_contact_infos().await.unwrap();
    assert_eq!(applied, 0);
    let wm = iw.core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    assert!(info
        .identity_manager
        .managed_identity(&owner)
        .expect("owner resident")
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

#[tokio::test]
async fn reserve_payment_address_needs_no_core_funds_and_rotates_with_core_send() {
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
    let (manager, persister, wallet_id, owner, contact) =
        register_sender_and_external_account().await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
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
    // A subsequent transparent send must draw a third address, not reuse
    // either durably exposed withdrawal destination.
    fund_bip44_account_0(&manager, wallet_id, 0xC5, 120_000).await;
    let signer = SeedSigner::new(*seed, Network::Testnet);
    with_accepting_broadcaster(iw)
        .dashpay()
        .send_payment(&owner, &contact, 50_000, None, &signer, &provider)
        .await
        .unwrap();
    let wm = iw.core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    let key = DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: owner.to_buffer(),
        friend_identity_id: contact.to_buffer(),
    };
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
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
    let (manager, persister, wallet_id, owner, contact) =
        register_sender_and_external_account().await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xC6, 120_000).await;
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let signer = SeedSigner::new(*seed, Network::Testnet);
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
    let (send_result, reserved) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(send, reserve)
    })
    .await
    .expect("reservation must not wait for the network broadcast");
    std::assert_matches!(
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
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
    let persister = Arc::new(RecordStorePersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);
    let addresses = install_external_account(&manager, wallet_id, owner, contact).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    *persister.allow_stores_then_fail.lock().unwrap() = Some(0);
    std::assert_matches!(
        wallet
            .identity()
            .dashpay()
            .reserve_payment_address(&owner, &contact, &provider)
            .await,
        Err(PlatformWalletError::PersisterStore(_))
    );
    *persister.allow_stores_then_fail.lock().unwrap() = None;
    *persister.fail_flush.lock().unwrap() = true;
    std::assert_matches!(
        wallet
            .identity()
            .dashpay()
            .reserve_payment_address(&owner, &contact, &provider)
            .await,
        Err(PlatformWalletError::Persistence(_))
    );
    *persister.fail_flush.lock().unwrap() = false;
    let next = wallet
        .identity()
        .dashpay()
        .reserve_payment_address(&owner, &contact, &provider)
        .await
        .unwrap();
    assert_ne!(next, addresses[0]);
    assert!(wallet
        .identity()
        .dashpay()
        .reserve_payment_address(&contact, &owner, &provider)
        .await
        .is_err());
}

#[tokio::test]
async fn should_not_hand_out_a_payment_address_whose_reservation_another_flush_dropped() {
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
    let (manager, persister, wallet_id, owner, contact) =
        register_sender_and_external_account().await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    *persister.buffered.lock().unwrap() = true;
    *persister.overtaken_by.lock().unwrap() = Some(wallet.persister().clone());
    let refused = iw
        .dashpay()
        .reserve_payment_address(&owner, &contact, &provider)
        .await;
    std::assert_matches!(&refused, Err(PlatformWalletError::Persistence(message))
            if message.contains("failed to flush payment-address reservation"));
    assert!(persister.overtaken_by.lock().unwrap().is_none());
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner, contact).await,
        vec![0]
    );
    let next = iw
        .dashpay()
        .reserve_payment_address(&owner, &contact, &provider)
        .await
        .unwrap();
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner, contact).await,
        vec![0, 1]
    );
    assert!(persister
        .stores
        .lock()
        .unwrap()
        .iter()
        .rev()
        .flat_map(|(_, cs)| &cs.account_address_pools)
        .flat_map(|pool| &pool.addresses)
        .any(|info| info.address == next && info.is_used()));
}

/// Persister that parks the FIRST external-pool store inside `store`,
/// after the caller has captured its whole-pool snapshot, until the
/// test releases it. Every store is recorded in arrival order so the
/// test can assert which snapshot reached the host last. Both waits
/// are bounded so a regression fails the test instead of wedging the
/// runtime on a worker thread parked inside a sync store.
struct PausingPoolPersister {
    stores: Mutex<Vec<PlatformWalletChangeSet>>,
    parked_once: std::sync::atomic::AtomicBool,
    entered: (Mutex<bool>, std::sync::Condvar),
    release: (Mutex<bool>, std::sync::Condvar),
}

impl PausingPoolPersister {
    const WAIT: std::time::Duration = std::time::Duration::from_secs(5);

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

    /// Block until `flag` is raised; `false` if `WAIT` elapsed first.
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
            // The snapshot is already in `changeset`; park before it
            // is recorded, exactly where a slow host write would sit.
            Self::signal(&self.entered);
            Self::wait_for(&self.release);
        }
        self.stores.lock().unwrap().push(changeset);
        Ok(())
    }
    noop_persistence!(flush, load);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reserve_payment_address_cannot_persist_ahead_of_a_paused_reservation() {
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
    let persister = Arc::new(PausingPoolPersister::new());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAC; 32]);
    let contact = Identifier::from([0xBD; 32]);
    install_external_account(&manager, wallet_id, owner, contact).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let reserve = |wallet: Arc<crate::wallet::platform_wallet::PlatformWallet>| {
        let seed = seed.clone();
        tokio::spawn(async move {
            let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
            wallet
                .identity()
                .dashpay()
                .reserve_payment_address(&owner, &contact, &provider)
                .await
        })
    };

    let first = reserve(Arc::clone(&wallet));
    // The first reservation has captured its snapshot and is parked
    // inside the host store, gate still held.
    let entered = Arc::clone(&persister);
    assert!(
        tokio::task::spawn_blocking(move || PausingPoolPersister::wait_for(&entered.entered))
            .await
            .unwrap()
    );

    let mut second = reserve(Arc::clone(&wallet));
    let raced = tokio::time::timeout(std::time::Duration::from_millis(500), &mut second).await;
    let leaked = persister.external_pool_snapshots();
    // Unpark the first store before any assertion so a failure
    // reports instead of wedging runtime shutdown on the parked worker.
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
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
    use key_wallet::account::account_collection::DashpayAccountKey;

    let (manager, persister, wallet_id) = make_watch_only_wallet().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();

    let owner = Identifier::from([0x11; 32]);
    // The contact whose RegisterReceiving op the drain should complete.
    let queued_contact = Identifier::from([0x33; 32]);
    // The (different) contact we try to pay — it has no external account,
    // so the send fails AFTER the drain has run.
    let pay_contact = Identifier::from([0x22; 32]);

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");

    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
        // A RegisterReceiving op the provider-only drain can complete.
        info.identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .dashpay_pending_contact_crypto_mut()
            .push(PendingContactCrypto {
                owner_identity_id: owner,
                contact_id: queued_contact,
                op: PendingContactCryptoOp::RegisterReceiving,
                enqueued_at_ms: 0,
            });
    }

    // A signer + provider derived from the same test seed — the production
    // posture (Keychain signer present on the send path).
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let signer = SeedSigner::new(*seed, Network::Testnet);

    // The send fails (no external account for `pay_contact`), but the drain
    // it runs first must have completed the queued RegisterReceiving op.
    let result = if reserve_only {
        let foreign = SeedCryptoProvider::from_seed([42; 64], Network::Testnet);
        std::assert_matches!(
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
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    let receiving_key = DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: owner.to_buffer(),
        friend_identity_id: queued_contact.to_buffer(),
    };
    assert!(info
        .core_wallet
        .accounts
        .dashpay_receival_accounts
        .contains_key(&receiving_key));
    assert!(!info
        .identity_manager
        .managed_identity(&owner)
        .expect("owner resident")
        .dashpay()
        .pending_contact_crypto
        .iter()
        .any(|e| e.contact_id == queued_contact));
}

#[tokio::test]
async fn send_payment_passes_external_lookup_once_account_built() {
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();

    let owner_id = Identifier::from([0x11; 32]);
    let contact_id = Identifier::from([0x22; 32]);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
    }

    // Build the external account via the faithful precomputed-shared-key
    // path (what the drain ultimately calls) so the send's lookup finds it.
    let shared_key = [0x55u8; 32];
    let iv = [0x11u8; 16];
    let compact = {
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
        let w = key_wallet::wallet::Wallet::from_seed_bytes(
            *seed,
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
    let encrypted = platform_encryption::encrypt_extended_public_key(&shared_key, &iv, &compact);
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

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let signer = SeedSigner::new(*seed, Network::Testnet);

    let err = iw
        .dashpay()
        .send_payment(&owner_id, &contact_id, 10_000, None, &signer, &provider)
        .await
        .expect_err("seedless test wallet has no UTXOs, so the build must fail");

    // The point: the external-account lookup PASSED. The error is a later
    // funding/build failure, NOT the missing-account precondition. A
    // `TransactionBuild` / funding error is the expected post-lookup
    // failure for a wallet with no spendable UTXOs; only an
    // `InvalidIdentityData` carrying the missing-account message would mean
    // the lookup still failed.
    if let PlatformWalletError::InvalidIdentityData(msg) = &err {
        assert!(
            !msg.contains("No DashpayExternalAccount found"),
            "send_payment must get PAST the external-account lookup once \
             the account is built, got: {msg}"
        );
    }
}

#[tokio::test]
async fn contact_payment_funds_from_a_dashpay_receiving_account() {
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();

    let owner_id = Identifier::from([0x11; 32]);
    let contact_id = Identifier::from([0x22; 32]);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
    }

    // The receiving side: register the account, then give it the wallet's
    // only money. BIP44 stays empty.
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

    // The sending side, so the external-account lookup passes.
    let shared_key = [0x55u8; 32];
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let compact = {
        let w = key_wallet::wallet::Wallet::from_seed_bytes(
            *seed,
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
    let signer = SeedSigner::new(*seed, Network::Testnet);
    let result = iw
        .dashpay()
        .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
        .await;

    // Whatever happens later (this wallet has no live broadcaster), the one
    // outcome the fix rules out is coin selection refusing for lack of
    // funds while a funded receiving account sits right there.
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
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();

    let owner_id = Identifier::from([0x11; 32]);
    let contact_id = Identifier::from([0x22; 32]);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
    }

    let shared_key = [0x55u8; 32];
    let iv = [0x11u8; 16];
    let compact = {
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
        let w = key_wallet::wallet::Wallet::from_seed_bytes(
            *seed,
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
    let encrypted = platform_encryption::encrypt_extended_public_key(&shared_key, &iv, &compact);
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

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let signer = SeedSigner::new(*seed, Network::Testnet);

    // Two failed builds in a row: without rollback each one consumes an
    // index and the pool's used range marches forward off-chain.
    for attempt in 1..=2 {
        iw.dashpay()
            .send_payment(&owner_id, &contact_id, 10_000, None, &signer, &provider)
            .await
            .expect_err(
                "seedless test wallet has no UTXOs, so the build must fail \
                 (attempt {attempt})",
            );
        let _ = attempt;
    }

    let wm = iw.core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    let key = DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: owner_id.to_buffer(),
        friend_identity_id: contact_id.to_buffer(),
    };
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
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();

    // 60_000 + 60_000, for an 80_000 payment: neither side alone is
    // enough, so selection must take from both and a retry must find both
    // free again.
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

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let signer = SeedSigner::new(*seed, Network::Testnet);

    let rejecting = with_rejecting_broadcaster(iw);
    let err = rejecting
        .dashpay()
        .send_payment(&owner_id, &contact_id, 80_000, None, &signer, &provider)
        .await
        .expect_err("the rejecting broadcaster must fail the send");
    std::assert_matches!(
        err,
        PlatformWalletError::TransactionBroadcast(_),
        "the send must reach the broadcast (so inputs were reserved), got: {err:?}"
    );

    // The retry is the assertion: it needs inputs from both accounts, so
    // it can only succeed if the rejection released both reservations.
    let accepting = with_accepting_broadcaster(iw);
    accepting
        .dashpay()
        .send_payment(&owner_id, &contact_id, 80_000, None, &signer, &provider)
        .await
        .expect(
            "an immediate retry must reselect every pooled input — a reservation left \
             on the contact-receiving account strands funds until the TTL backstop",
        );
}

#[tokio::test]
async fn send_payment_rejected_broadcast_returns_the_address_to_the_pool() {
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
    use key_wallet::account::AccountType;

    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();

    // Fund the wallet so build + sign succeed and the send reaches the
    // broadcast (and its preceding reservation persist).
    fund_bip44_account_0(&manager, wallet_id, 0xB7, 120_000).await;

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let signer = SeedSigner::new(*seed, Network::Testnet);

    // Clear the store log so the assertions below see only the send's
    // own writes.
    persister.stores.lock().unwrap().clear();

    let iw_send = with_rejecting_broadcaster(iw);
    let err = iw_send
        .dashpay()
        .send_payment(&owner_id, &contact_id, 50_000, None, &signer, &provider)
        .await
        .expect_err("the rejecting broadcaster must fail the send");
    std::assert_matches!(
        err,
        PlatformWalletError::TransactionBroadcast(_),
        "expected the definitive-rejection error, got: {err:?}"
    );

    // In-memory: the address is back in the pool.
    {
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        let key = DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner_id.to_buffer(),
            friend_identity_id: contact_id.to_buffer(),
        };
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

    // Persisted: the flip went out before the broadcast, so the revert
    // must have been stored after it — the LAST persisted snapshot of
    // the external account's pool shows no used address.
    let stores = persister.stores.lock().unwrap();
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
        .expect("the send must have persisted external-account pool snapshots");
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
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
    use key_wallet::account::AccountType;

    // Probe persister: on every contact-pool store (a changeset carrying
    // an external account's address pools), records whether the shared
    // wallet-manager write lock was already released — a `try_read`
    // succeeds iff no writer holds it. A `Weak` back-reference avoids a
    // persister <-> manager cycle.
    type ManagerLock = tokio::sync::RwLock<
        key_wallet_manager::WalletManager<crate::wallet::platform_wallet::PlatformWalletInfo>,
    >;
    struct LockProbePersister {
        manager: Mutex<Option<std::sync::Weak<ManagerLock>>>,
        /// `Some(true)`: every external-pool store seen ran with the write
        /// lock released; `Some(false)`: one ran with the lock still held;
        /// `None`: never seen.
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
        noop_persistence!(flush, load);
    }

    let probe = Arc::new(LockProbePersister {
        manager: Mutex::new(None),
        external_pool_store_unlocked: Mutex::new(None),
    });
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&probe)).await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    // Point the probe at the shared manager lock the send will contend on.
    *probe.manager.lock().unwrap() = Some(Arc::downgrade(&iw.core.wallet_manager));

    let owner_id = Identifier::from([0x11; 32]);
    let contact_id = Identifier::from([0x22; 32]);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &WalletPersister::new(wallet_id, Arc::clone(&probe) as _),
            )
            .unwrap();
    }

    // Build the external account (same faithful precomputed-shared-key
    // path as `send_payment_passes_external_lookup_once_account_built`).
    let shared_key = [0x55u8; 32];
    let iv = [0x11u8; 16];
    let compact = {
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
        let w = key_wallet::wallet::Wallet::from_seed_bytes(
            *seed,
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
    let encrypted = platform_encryption::encrypt_extended_public_key(&shared_key, &iv, &compact);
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

    // Isolate the assertion to the send path: forget any external-pool
    // store the registration round may have made (that one runs under the
    // registration write guard).
    *probe.external_pool_store_unlocked.lock().unwrap() = None;

    // Fund BIP-44 account 0 so the send builds, signs, and broadcasts —
    // reaching the reservation persist, which fires only on the path to
    // broadcast (a funding-build failure returns before it), and the
    // settlement persist after it.
    fund_bip44_account_0(&manager, wallet_id, 0xA1, 100_000).await;

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let signer = SeedSigner::new(*seed, Network::Testnet);

    let iw_send = with_accepting_broadcaster(iw);
    iw_send
        .dashpay()
        .send_payment(&owner_id, &contact_id, 50_000, None, &signer, &provider)
        .await
        .expect("funded + signable send must succeed through the accepting broadcaster");

    // The contact pool was persisted (Some(_)) AND every store ran after
    // the write guard was released (Some(true)). Some(false) means one
    // ran under the held write guard; None means none was persisted.
    let observed = *probe.external_pool_store_unlocked.lock().unwrap();
    assert_eq!(
        observed,
        Some(true),
        "send_payment must persist the external-account pool AFTER \
         releasing the wallet-manager write lock (observed: {observed:?})"
    );
}

/// Broadcaster stub that accepts every transaction, so a send-path test
/// can reach `send_payment`'s return value. The production `identity()`
/// pins [`SpvBroadcaster`], whose runtime is never started in tests
/// (`broadcast` returns `Rejected { "SPV client not started" }`); the
/// `IdentityWallet<B>` broadcaster generic is the sanctioned injection
/// seam, exercised here with the same-crate `pub(crate)` fields. The
/// build + sign + fee computation all run for real — only the network
/// transport is stubbed.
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
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();

    // ONE spendable UTXO, so the competing build can only select the very
    // outpoint the parked transaction already spends.
    fund_bip44_account_0(&manager, wallet_id, 0xD1, 1_000_000).await;
    let funded = dashcore::OutPoint {
        txid: dashcore::Txid::from_slice(&[0xD1; 32]).unwrap(),
        vout: 0,
    };

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let signer = SeedSigner::new(*seed, Network::Testnet);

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
        // Parked inside `broadcast`: signed, guard dropped, nothing
        // submitted — the exact window the fence has to cover.
        entered.wait().await;

        // Ordinary historical catch-up, well past key-wallet's reservation
        // TTL. The parked build's reservation is swept; nothing but the
        // fence is holding its input now.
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
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();

    fund_bip44_account_0(&manager, wallet_id, 0xD2, 1_000_000).await;
    let funded = dashcore::OutPoint {
        txid: dashcore::Txid::from_slice(&[0xD2; 32]).unwrap(),
        vout: 0,
    };

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let signer = SeedSigner::new(*seed, Network::Testnet);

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
        // Signed, build guard dropped, parked inside `broadcast`.
        entered.wait().await;

        // Take the manager WRITE lock and keep it: the rejection cleanup
        // below wants the READ lock, so it is pinned outside this hold.
        let held = iw.core.wallet_manager.write().await;

        // Let the broadcaster return `Rejected`. The send now runs its
        // rejection arm; the cleanup blocks on the read lock.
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

    // …and once the cleanup HAS run, the fence comes down: a definitive
    // rejection is provable evidence nothing reached the wire, so the
    // input must be immediately reselectable.
    assert_eq!(
        wallet_arc.generation().in_broadcast_fence_state(&funded),
        None
    );
}

#[tokio::test]
async fn cancelling_the_rejected_broadcast_cleanup_leaves_no_fence() {
    use std::task::{Context, Poll, Waker};

    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

    /// One manual poll of `future` with a waker that wakes nothing — the
    /// test itself decides when to poll again, which is what makes the
    /// interleaving deterministic rather than scheduled.
    fn poll_now<F: std::future::Future>(mut future: std::pin::Pin<&mut F>) -> Poll<F::Output> {
        future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
    }

    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();

    fund_bip44_account_0(&manager, wallet_id, 0xD3, 1_000_000).await;
    let funded = dashcore::OutPoint {
        txid: dashcore::Txid::from_slice(&[0xD3; 32]).unwrap(),
        vout: 0,
    };

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let signer = SeedSigner::new(*seed, Network::Testnet);

    let entered = Arc::new(tokio::sync::Barrier::new(2));
    let release = Arc::new(tokio::sync::Barrier::new(2));
    let gated = with_gated_rejecting_broadcaster(iw, Arc::clone(&entered), Arc::clone(&release));

    let dashpay = gated.dashpay();
    // Box the future so dropping the binding genuinely drops — cancels —
    // the send itself (`tokio::pin!` would leave the future alive on the
    // stack behind the dropped `Pin` reference).
    let mut send =
        Box::pin(dashpay.send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider));

    // 1. Drive the send until it parks inside the broadcaster: built,
    //    signed, fence pinned, build guard released.
    assert!(poll_now(send.as_mut()).is_pending());
    entered.wait().await;

    // 2. Take the manager WRITE lock and keep it: the rejection cleanup
    //    below needs the READ side, so it cannot complete while this is
    //    held — the await cancellation will strike inside.
    let held = iw.core.wallet_manager.write().await;

    // 3. Let the broadcaster's rejection through, and drive the send into
    //    its rejection arm until it parks on the cleanup's manager-lock
    //    acquisition.
    assert!(poll_now(send.as_mut()).is_pending());
    release.wait().await;
    assert!(poll_now(send.as_mut()).is_pending());

    // Sanity: rejection established, cleanup pending, fence still raised
    // by the live pin — the exact state the finding starts from.
    assert_eq!(
        wallet_arc.generation().in_broadcast_fence_state(&funded),
        Some((1, false, false))
    );

    // 4. CANCELLATION: drop the send future mid-cleanup-await.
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

/// Broadcaster stub that PARKS inside `broadcast` — the production
/// suspension the in-broadcast fence exists to cover. It signals `entered`
/// once it has the transaction (guard already dropped, nothing submitted)
/// and waits on `release` before returning.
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

/// Re-specialize a live `IdentityWallet<SpvBroadcaster>` onto the
/// accepting broadcaster, sharing every other Arc (wallet manager, SDK,
/// asset locks, persister, operation gates) so the two handles operate on the
/// same wallet state.
fn with_accepting_broadcaster(
    real: &IdentityWallet<SpvBroadcaster>,
) -> IdentityWallet<AcceptingBroadcaster> {
    with_identity_broadcaster(real, AcceptingBroadcaster)
}

/// Broadcaster stub that definitively rejects every transaction, for the
/// rejected-broadcast cleanup paths. Build + sign run for real; only the
/// network says no.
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

/// [`with_accepting_broadcaster`], but the transport definitively
/// rejects.
fn with_rejecting_broadcaster(
    real: &IdentityWallet<SpvBroadcaster>,
) -> IdentityWallet<RejectingBroadcaster> {
    with_identity_broadcaster(real, RejectingBroadcaster)
}

/// `real` with `broadcaster` in place of its own.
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

/// Plant a single spendable UTXO of `value_duffs` on BIP-44 account 0's
/// first pool address (a real derived address, so its derivation path is
/// resolvable and [`SeedSigner`] can sign the funding input).
async fn fund_bip44_account_0<P: PlatformWalletPersistence + 'static>(
    manager: &Arc<PlatformWalletManager<P>>,
    wallet_id: WalletId,
    txid_byte: u8,
    value_duffs: u64,
) {
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let mut wm = iw.core.wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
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

/// Create a testnet wallet, add the sender identity, and register the
/// external contact account for `(owner, contact)` via the faithful
/// precomputed-shared-key path — the shared setup the two full-send fee
/// tests build on (mirrors
/// `send_payment_passes_external_lookup_once_account_built` up to the send).
async fn register_sender_and_external_account() -> (
    Arc<PlatformWalletManager<RecordingPersister>>,
    Arc<RecordingPersister>,
    WalletId,
    Identifier,
    Identifier,
) {
    let (manager, persister, wallet_id) = make_wallet().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();

    let owner_id = Identifier::from([0x11; 32]);
    let contact_id = Identifier::from([0x22; 32]);
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                bare_identity([0x11; 32]),
                0,
                wallet_id,
                &WalletPersister::new(wallet_id, Arc::clone(&persister) as _),
            )
            .unwrap();
    }

    let shared_key = [0x55u8; 32];
    let iv = [0x11u8; 16];
    let compact = {
        let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
        let w = key_wallet::wallet::Wallet::from_seed_bytes(
            *seed,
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
    let encrypted = platform_encryption::encrypt_extended_public_key(&shared_key, &iv, &compact);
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

    (manager, persister, wallet_id, owner_id, contact_id)
}

#[tokio::test]
async fn send_payment_reports_exact_fee_folding_dropped_dust_change() {
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;

    // One UTXO of V = A + 22,900. At 100 duffs/byte the size-based fee
    // for 1 input + 1 output is 19,200 duffs and the coin selector
    // reserves 22,600 (it sizes with a phantom change output); the
    // resulting change (300) is below the 546-duff dust threshold, so the
    // builder drops it and emits ONLY the payment output. The real fee is
    // therefore V − A = 22,900, NOT the 19,200-duff size fee.
    let amount = 50_000u64;
    let funded = amount + 22_900;
    fund_bip44_account_0(&manager, wallet_id, 0xA1, funded).await;

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let signer = SeedSigner::new(*seed, Network::Testnet);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = with_accepting_broadcaster(wallet.identity());

    let (_txid, entry, fee) = iw
        .dashpay()
        .send_payment(&owner_id, &contact_id, amount, None, &signer, &provider)
        .await
        .expect("funded + signable send must succeed through the accepting broadcaster");

    // Exact fee = Σ(selected input values) − Σ(output values). The single
    // funded UTXO is the only input, and because the dust change was
    // dropped the only output is the payment itself, so Σout == amount.
    assert_eq!(fee, funded - amount);
    // fee == funded − amount can ONLY hold when Σout == amount, i.e. no
    // change output was emitted: any change output would make Σout larger
    // and the fee strictly smaller. So this equality alone proves the
    // dust-drop.
    assert_eq!(entry.amount_duffs, amount);
}

#[tokio::test]
async fn should_report_funds_awaiting_finality_for_a_contact_payment_over_waiting_coins() {
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let funded = 500_000u64;
    fund_bip44_account_0(&manager, wallet_id, 0xF1, funded).await;

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = with_accepting_broadcaster(wallet.identity());
    let wallet_manager = Arc::clone(&iw.core.wallet_manager);
    let set_finality = |is_confirmed: bool, is_instantlocked: bool| {
        let wallet_manager = Arc::clone(&wallet_manager);
        async move {
            let mut wm = wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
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

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let signer = SeedSigner::new(*seed, Network::Testnet);

    set_finality(false, false).await;
    let err = iw
        .dashpay()
        .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
        .await
        .unwrap_err();
    std::assert_matches!(
            err,
            PlatformWalletError::CoreFundsAwaitingFinality { waiting } if waiting == funded,
        "expected a waiting refusal naming the coin, got {err:?}");

    set_finality(false, true).await;
    iw.dashpay()
        .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
        .await
        .expect("an InstantSend-locked coin funds the payment");
}

#[tokio::test]
async fn send_payment_reports_size_fee_when_change_is_emitted() {
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;

    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;

    // One UTXO of V = A + 23,600. Change = V − A − size_fee = 23,600 −
    // 22,600 = 1000 > 546, so the builder emits a 1000-duff change output.
    // Σout = A + 1000, so the fee is V − Σout = 22,600 — the size-based fee
    // for a 1-input, 2-output type-3 tx (226 bytes: base 78 + 148 input)
    // at 100 duffs/byte, with NO dust folded in.
    let amount = 50_000u64;
    let funded = amount + 23_600;
    fund_bip44_account_0(&manager, wallet_id, 0xB2, funded).await;

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let signer = SeedSigner::new(*seed, Network::Testnet);

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = with_accepting_broadcaster(wallet.identity());

    let (_txid, _entry, fee) = iw
        .dashpay()
        .send_payment(&owner_id, &contact_id, amount, None, &signer, &provider)
        .await
        .expect("funded + signable send must succeed through the accepting broadcaster");

    // The change output absorbed the remainder: the fee is the plain
    // size-based fee, NOT the full V − A.
    assert!(
        fee < funded - amount,
        "with a change output emitted the fee must be smaller than V − A \
         (the change absorbs the remainder), got fee={fee}, V−A={}",
        funded - amount
    );
    assert_eq!(fee, 22_600);
}

// -----------------------------------------------------------------------
// Prepared (two-step) contact payments
// -----------------------------------------------------------------------

/// The same wallet's core handle, re-specialized onto a test broadcaster:
/// shares the manager and the generation, so the age guard and the
/// in-broadcast fence see the real wallet.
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
}

fn test_signer_and_provider() -> (
    SeedSigner,
    crate::wallet::identity::network::contact_requests::SeedCryptoProvider,
) {
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    (
        SeedSigner::new(*seed, Network::Testnet),
        crate::wallet::identity::network::contact_requests::SeedCryptoProvider::from_seed(
            *seed,
            Network::Testnet,
        ),
    )
}

async fn external_used_indices<P: PlatformWalletPersistence + 'static>(
    manager: &Arc<PlatformWalletManager<P>>,
    wallet_id: WalletId,
    owner_id: Identifier,
    contact_id: Identifier,
) -> Vec<u32> {
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let wm = wallet.identity().core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet_id).unwrap();
    let account = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get(&DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner_id.to_buffer(),
            friend_identity_id: contact_id.to_buffer(),
        })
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

/// The script the payment output of `tx` pays — found by its amount, since
/// the builder does not keep the payment output first.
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

/// Let the wallet observe, chain-locked, a payment to `address` made from
/// coins it does not hold — another device on the same seed paying the
/// contact — through key-wallet's own transaction checking. Then drop the
/// account's records, as the ChainLock eviction does without
/// `keep-finalized-transactions`, so only the address state is left as
/// evidence of the payment.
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

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let mut wm = wallet.identity().core.wallet_manager.write().await;
    let (core_wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
    let tx = dashcore::Transaction {
        version: 2,
        lock_time: 0,
        input: vec![dashcore::TxIn {
            previous_output: dashcore::OutPoint::new(
                dashcore::Txid::from_slice(&[txid_byte; 32]).expect("txid"),
                0,
            ),
            ..Default::default()
        }],
        output: vec![dashcore::TxOut {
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
    assert!(result.is_relevant);
    let account = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get_mut(&DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner_id.to_buffer(),
            friend_identity_id: contact_id.to_buffer(),
        })
        .unwrap();
    account.transactions_mut().clear();
}

#[tokio::test]
async fn should_send_the_transaction_whose_fee_the_prepared_payment_showed() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xD1, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let core = core_with(wallet_arc.core(), AcceptingBroadcaster);

    persister.stores.lock().unwrap().clear();
    let prepared = iw
        .dashpay()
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
        .expect("a funded wallet prepares the payment");
    let fee = prepared.fee_duffs();
    let prepared_txid = prepared.txid();
    assert!(fee > 0);
    assert_eq!(prepared.total_duffs(), 50_000 + fee);
    assert_eq!(persisted_external_pool_snapshots(&persister), 0);
    assert!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id)
            .await
            .is_empty()
    );

    let (txid, entry, sent_fee) = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .expect("the accepting broadcaster takes it");
    assert_eq!(txid, prepared_txid);
    assert_eq!(sent_fee, fee);
    assert_eq!(entry.amount_duffs, 50_000);
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
        vec![0]
    );
    assert_eq!(persisted_external_pool_snapshots(&persister), 2);
    let recorded = {
        let wm = iw.core.wallet_manager.read().await;
        wm.get_wallet_info(&wallet_id)
            .and_then(|info| info.identity_manager.managed_identity(&owner_id))
            .map(|identity| identity.dashpay().payments.contains_key(&txid.to_string()))
    };
    assert_eq!(recorded, Some(true));
}

#[tokio::test]
async fn should_free_inputs_and_persist_nothing_when_a_prepared_payment_is_abandoned() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    // One coin: while it is reserved nothing else can fund a payment.
    fund_bip44_account_0(&manager, wallet_id, 0xD2, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let core = core_with(wallet_arc.core(), AcceptingBroadcaster);

    persister.stores.lock().unwrap().clear();
    let first = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    let first_output = payment_script(first.transaction(), 100_000);

    let blocked = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await;
    assert!(blocked.is_err());

    iw.dashpay().abandon_prepared_payment(first).await;
    assert!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id)
            .await
            .is_empty()
    );
    assert_eq!(persisted_external_pool_snapshots(&persister), 0);

    let again = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .expect("abandon released the reservation");
    assert_eq!(payment_script(again.transaction(), 100_000), first_output);
    iw.dashpay().abandon_prepared_payment(again).await;
}

#[tokio::test]
async fn should_refuse_a_second_payment_prepared_to_the_same_address() {
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xD6, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let core = core_with(wallet_arc.core(), AcceptingBroadcaster);

    let first = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            30_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    iw.dashpay().send_prepared_payment(first).await.unwrap();
    // The first payment's change is still unconfirmed and its input is
    // spent, so the second needs a coin of its own.
    fund_bip44_account_0(&manager, wallet_id, 0xD7, 120_000).await;
    let second = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            30_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
        vec![0]
    );

    // A third prepared before the second is sent targets the same address
    // as the second.
    fund_bip44_account_0(&manager, wallet_id, 0xD8, 120_000).await;
    let third = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            30_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    assert_eq!(
        payment_script(second.transaction(), 30_000),
        payment_script(third.transaction(), 30_000)
    );
    iw.dashpay().send_prepared_payment(second).await.unwrap();
    let err = iw
        .dashpay()
        .send_prepared_payment(third)
        .await
        .expect_err("the address the second payment took must not be paid again");
    std::assert_matches!(
        err,
        PlatformWalletError::PreparedPaymentAddressTaken(_),
        "got {err:?}"
    );
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id)
            .await
            .len(),
        2
    );
    let retry = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            30_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    iw.dashpay().abandon_prepared_payment(retry).await;
}

#[tokio::test]
async fn should_keep_an_address_paid_meanwhile_used_after_its_record_is_evicted() {
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xD5, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let core = core_with(wallet_arc.core(), AcceptingBroadcaster);
    let address_of = |prepared: &crate::PreparedDashPayPayment<AcceptingBroadcaster>| {
        dashcore::Address::from_script(
            &payment_script(prepared.transaction(), 50_000),
            Network::Testnet,
        )
        .unwrap()
    };

    // Send refused.
    let prepared = iw
        .dashpay()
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
    let paid = address_of(&prepared);
    observe_foreign_payment_then_evict(&manager, wallet_id, owner_id, contact_id, &paid, 0xE1)
        .await;
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .expect_err("a second payment to an address already paid must not go out");
    std::assert_matches!(
        err,
        PlatformWalletError::PreparedPaymentAddressTaken(_),
        "got {err:?}"
    );
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
        vec![0]
    );

    // Abandon leaves it used.
    let prepared = iw
        .dashpay()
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
        .expect("the refused send released its inputs");
    let paid_next = address_of(&prepared);
    assert_ne!(paid_next, paid);
    observe_foreign_payment_then_evict(&manager, wallet_id, owner_id, contact_id, &paid_next, 0xE2)
        .await;
    iw.dashpay().abandon_prepared_payment(prepared).await;
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id)
            .await
            .len(),
        2
    );
}

#[tokio::test]
async fn should_refuse_and_mark_an_available_address_a_record_pays() {
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;

    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xDB, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let core = core_with(wallet_arc.core(), AcceptingBroadcaster);

    let prepared = iw
        .dashpay()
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
    let paid_script = payment_script(prepared.transaction(), 50_000);
    let paid_address = dashcore::Address::from_script(&paid_script, Network::Testnet).unwrap();
    {
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        let account = info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .get_mut(&DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner_id.to_buffer(),
                friend_identity_id: contact_id.to_buffer(),
            })
            .unwrap();
        // A record only, the address left available — the state a revert
        // without the record check used to leave behind.
        let record = tx_record_with_outputs(
            key_wallet::transaction_checking::TransactionContext::Mempool,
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
        .expect_err("an address a record pays must not be paid again");
    std::assert_matches!(
        err,
        PlatformWalletError::PreparedPaymentAddressTaken(_),
        "got {err:?}"
    );
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
        vec![0]
    );
    let next = iw
        .dashpay()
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
    assert_ne!(payment_script(next.transaction(), 50_000), paid_script);
    iw.dashpay().abandon_prepared_payment(next).await;
}

#[tokio::test]
async fn should_return_inputs_and_address_when_a_prepared_payment_is_rejected() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xD3, 120_000).await;
    let (signer, provider) = test_signer_and_provider();

    let rejecting = core_with(wallet_arc.core(), RejectingBroadcaster);
    let prepared = iw
        .dashpay()
        .prepare_payment(
            &rejecting,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    let rejected_output = payment_script(prepared.transaction(), 100_000);
    persister.stores.lock().unwrap().clear();
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .expect_err("the rejecting broadcaster fails the send");
    std::assert_matches!(
        err,
        PlatformWalletError::TransactionBroadcast(_),
        "got {err:?}"
    );
    assert!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id)
            .await
            .is_empty()
    );
    assert_eq!(persisted_external_pool_snapshots(&persister), 2);

    let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
    let retry = iw
        .dashpay()
        .prepare_payment(
            &accepting,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .expect("the rejection released the only coin");
    assert_eq!(
        payment_script(retry.transaction(), 100_000),
        rejected_output
    );
    iw.dashpay().send_prepared_payment(retry).await.unwrap();
}

#[tokio::test]
async fn should_keep_address_and_inputs_when_a_prepared_payment_maybe_sent() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    // One coin, so a second prepare can only succeed by reselecting it.
    fund_bip44_account_0(&manager, wallet_id, 0xD9, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let core = core_with(wallet_arc.core(), MaybeSentBroadcaster);

    let prepared = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    persister.stores.lock().unwrap().clear();
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .expect_err("an unknown outcome is not a success");
    std::assert_matches!(
        err,
        PlatformWalletError::TransactionBroadcastUnconfirmed(_),
        "got {err:?}"
    );
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
        vec![0]
    );
    assert_eq!(persisted_external_pool_snapshots(&persister), 2);
    let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
    let again = iw
        .dashpay()
        .prepare_payment(
            &accepting,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await;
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
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    // One coin, so the retry proves the inputs were released.
    fund_bip44_account_0(&manager, wallet_id, 0xDA, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let core = core_with(wallet_arc.core(), AcceptingBroadcaster);

    let prepared = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    let first_output = payment_script(prepared.transaction(), 100_000);
    *persister.fail_stores.lock().unwrap() = true;
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .expect_err("an unstored reservation must not be broadcast");
    *persister.fail_stores.lock().unwrap() = false;
    std::assert_matches!(err, PlatformWalletError::PersisterStore(_), "got {err:?}");
    assert!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id)
            .await
            .is_empty()
    );
    let retry = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .expect("the failed send released the only coin");
    assert_eq!(payment_script(retry.transaction(), 100_000), first_output);
    iw.dashpay().abandon_prepared_payment(retry).await;
}

#[tokio::test]
async fn should_refuse_a_stale_prepared_payment_before_the_mark() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xD4, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let core = core_with(wallet_arc.core(), RejectingBroadcaster);

    let prepared = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    {
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        let height = info.core_wallet.last_processed_height();
        info.core_wallet.update_last_processed_height(
            height + crate::wallet::reservations::RESERVATION_MAX_AGE_BLOCKS,
        );
    }
    persister.stores.lock().unwrap().clear();
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .expect_err("an aged reservation must not be broadcast");
    // The rejecting broadcaster would have answered TransactionBroadcast:
    // StaleReservation proves the send stopped before it.
    std::assert_matches!(err, PlatformWalletError::StaleReservation, "got {err:?}");
    assert!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id)
            .await
            .is_empty()
    );
    assert_eq!(persisted_external_pool_snapshots(&persister), 0);
    let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
    let again = iw
        .dashpay()
        .prepare_payment(
            &accepting,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .expect("the refusal released the coin for a fresh prepare");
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

/// Accepts every transaction, recording what was durable when it ran: the
/// flush count and whether the last stored contact pool had the payment's
/// address reserved.
struct DurabilityProbeBroadcaster {
    persister: Arc<RecordingPersister>,
    seen: Mutex<Option<(usize, bool)>>,
}

#[async_trait::async_trait]
impl TransactionBroadcaster for DurabilityProbeBroadcaster {
    async fn broadcast(
        &self,
        transaction: &dashcore::Transaction,
    ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
        use key_wallet::managed_account::address_pool::AddressState;

        let flushes = self
            .persister
            .flushes
            .load(std::sync::atomic::Ordering::SeqCst);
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
        *self.seen.lock().unwrap() = Some((flushes, reserved));
        Ok(transaction.txid())
    }
}

#[tokio::test]
async fn should_durably_reserve_a_prepared_payment_before_the_broadcast() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xDC, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    *persister.buffered.lock().unwrap() = true;
    let probe = Arc::new(DurabilityProbeBroadcaster {
        persister: Arc::clone(&persister),
        seen: Mutex::new(None),
    });
    let core = core_with_shared(wallet_arc.core(), Arc::clone(&probe));

    let prepared = iw
        .dashpay()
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
    let flushes_before = persister.flushes.load(std::sync::atomic::Ordering::SeqCst);
    iw.dashpay().send_prepared_payment(prepared).await.unwrap();
    let (flushes_at_broadcast, reserved_at_broadcast) = probe.seen.lock().unwrap().unwrap();
    assert!(flushes_at_broadcast > flushes_before);
    assert!(reserved_at_broadcast);
}

#[tokio::test]
async fn should_send_nothing_when_a_prepared_reservation_cannot_be_flushed() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    // One coin, so the retry proves the inputs were released.
    fund_bip44_account_0(&manager, wallet_id, 0xDD, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let probe = Arc::new(DurabilityProbeBroadcaster {
        persister: Arc::clone(&persister),
        seen: Mutex::new(None),
    });
    let core = core_with_shared(wallet_arc.core(), Arc::clone(&probe));

    let prepared = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    let first_output = payment_script(prepared.transaction(), 100_000);
    *persister.buffered.lock().unwrap() = true;
    *persister.fail_flushes.lock().unwrap() = true;
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .expect_err("an unflushed reservation must not be broadcast");
    *persister.fail_flushes.lock().unwrap() = false;
    std::assert_matches!(
            &err,
            PlatformWalletError::PersisterFlush(source)
                if source.kind() == Some(PersistenceErrorKind::Transient),
        "got {err:?}");
    assert!(probe.seen.lock().unwrap().is_none());
    assert!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id)
            .await
            .is_empty()
    );
    let retry = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .expect("the failed send released the only coin");
    assert_eq!(payment_script(retry.transaction(), 100_000), first_output);
    iw.dashpay().abandon_prepared_payment(retry).await;
}

#[tokio::test]
async fn should_send_nothing_when_another_flush_dropped_a_prepared_reservation() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    // One coin, so the retry proves the inputs were released.
    fund_bip44_account_0(&manager, wallet_id, 0xD1, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let probe = Arc::new(DurabilityProbeBroadcaster {
        persister: Arc::clone(&persister),
        seen: Mutex::new(None),
    });
    let core = core_with_shared(wallet_arc.core(), Arc::clone(&probe));

    let prepared = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    let first_output = payment_script(prepared.transaction(), 100_000);
    *persister.buffered.lock().unwrap() = true;
    *persister.overtaken_by.lock().unwrap() = Some(wallet_arc.persister().clone());
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .expect_err("a reservation another flush dropped must not be broadcast");
    std::assert_matches!(
            &err,
            PlatformWalletError::PersisterFlush(source)
                if source.kind() == Some(PersistenceErrorKind::Fatal),
        "got {err:?}");
    assert!(persister.overtaken_by.lock().unwrap().is_none());
    assert!(probe.seen.lock().unwrap().is_none());
    assert!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id)
            .await
            .is_empty()
    );
    let retry = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .expect("the failed send released the only coin");
    assert_eq!(payment_script(retry.transaction(), 100_000), first_output);
    iw.dashpay()
        .send_prepared_payment(retry)
        .await
        .expect("the retry's reservation is durable");
    assert!(probe
        .seen
        .lock()
        .unwrap()
        .is_some_and(|(_, reserved)| reserved));
}

#[tokio::test]
async fn should_send_nothing_when_another_flush_took_a_prepared_reservation_and_put_it_back() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    // One coin, so the retry proves the inputs were released.
    fund_bip44_account_0(&manager, wallet_id, 0xD3, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let probe = Arc::new(DurabilityProbeBroadcaster {
        persister: Arc::clone(&persister),
        seen: Mutex::new(None),
    });
    let core = core_with_shared(wallet_arc.core(), Arc::clone(&probe));

    let prepared = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    *persister.buffered.lock().unwrap() = true;
    persister
        .overtaking_puts_back
        .store(true, std::sync::atomic::Ordering::SeqCst);
    *persister.overtaken_by.lock().unwrap() = Some(wallet_arc.persister().clone());
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .expect_err("a reservation another flush holds must not be broadcast");
    std::assert_matches!(
            &err,
            PlatformWalletError::PersisterFlush(source)
                if source.kind() == Some(PersistenceErrorKind::Transient),
        "got {err:?}");
    assert!(persister.overtaken_by.lock().unwrap().is_none());
    assert!(probe.seen.lock().unwrap().is_none());
    assert!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id)
            .await
            .is_empty()
    );
    let retry = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .expect("the failed send released the only coin");
    iw.dashpay()
        .send_prepared_payment(retry)
        .await
        .expect("the retry's reservation is durable");
    assert!(probe
        .seen
        .lock()
        .unwrap()
        .is_some_and(|(_, reserved)| reserved));
}

#[tokio::test]
async fn should_send_nothing_when_another_flush_dropped_a_send_s_reservation() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    // One coin, so the retry proves the inputs were released.
    fund_bip44_account_0(&manager, wallet_id, 0xD2, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let sending = with_identity_broadcaster(
        iw,
        DurabilityProbeBroadcaster {
            persister: Arc::clone(&persister),
            seen: Mutex::new(None),
        },
    );
    *persister.buffered.lock().unwrap() = true;
    *persister.overtaken_by.lock().unwrap() = Some(wallet_arc.persister().clone());
    let err = sending
        .dashpay()
        .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
        .await
        .expect_err("a reservation another flush dropped must not be broadcast");
    std::assert_matches!(
            &err,
            PlatformWalletError::PersisterFlush(source)
                if source.kind() == Some(PersistenceErrorKind::Fatal),
        "got {err:?}");
    assert!(persister.overtaken_by.lock().unwrap().is_none());
    assert!(sending.core.broadcaster.seen.lock().unwrap().is_none());
    assert!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id)
            .await
            .is_empty()
    );
    sending
        .dashpay()
        .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
        .await
        .expect("the failed send released the only coin");
    assert!(sending
        .core
        .broadcaster
        .seen
        .lock()
        .unwrap()
        .is_some_and(|(_, reserved)| reserved));
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
        vec![0]
    );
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
        let blocked = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            self.generation.teardown_guard(),
        )
        .await
        .is_err();
        *self.teardown_blocked.lock().unwrap() = Some(blocked);
        Ok(transaction.txid())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_hold_the_lifecycle_gate_through_a_prepared_broadcast() {
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xDE, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let teardown_blocked = Arc::new(Mutex::new(None));
    let core = core_with(
        wallet_arc.core(),
        TeardownProbeBroadcaster {
            generation: Arc::clone(wallet_arc.core().generation()),
            teardown_blocked: Arc::clone(&teardown_blocked),
        },
    );

    let prepared = iw
        .dashpay()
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
    iw.dashpay().send_prepared_payment(prepared).await.unwrap();
    assert_eq!(*teardown_blocked.lock().unwrap(), Some(true));
}

#[tokio::test]
async fn should_refuse_a_removed_wallets_prepared_payment_before_the_network() {
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    fund_bip44_account_0(&manager, wallet_id, 0xDF, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    // Rejecting, so a send that reached the broadcaster would surface as
    // `TransactionBroadcast` rather than the refusal.
    let core = core_with(wallet_arc.core(), RejectingBroadcaster);
    let prepared = wallet_arc
        .identity()
        .dashpay()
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
        .identity()
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .expect_err("a removed wallet's payment is not sent");
    std::assert_matches!(
        err,
        PlatformWalletError::WalletRemovedBeforeSend(_),
        "got {err:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_persist_a_reserved_payout_address_ahead_of_a_paused_prepared_send() {
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
    let persister = Arc::new(PausingPoolPersister::new());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = Identifier::from([0xAE; 32]);
    let contact = Identifier::from([0xBE; 32]);
    install_external_account(&manager, wallet_id, owner, contact).await;
    fund_bip44_account_0(&manager, wallet_id, 0xE0, 120_000).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let (signer, provider) = test_signer_and_provider();
    let core = core_with(wallet.core(), AcceptingBroadcaster);
    let prepared = wallet
        .identity()
        .dashpay()
        .prepare_payment(&core, &owner, &contact, 50_000, None, &signer, &provider)
        .await
        .unwrap();
    assert!(persister.external_pool_snapshots().is_empty());

    let sending = Arc::clone(&wallet);
    let mut send = tokio::spawn(async move {
        sending
            .identity()
            .dashpay()
            .send_prepared_payment(prepared)
            .await
    });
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
            .identity()
            .dashpay()
            .reserve_payment_address(&owner, &contact, &provider)
            .await
    });
    let raced = tokio::time::timeout(std::time::Duration::from_millis(500), &mut reserve).await;
    let leaked = persister.external_pool_snapshots();
    // Unpark before asserting, so a failure reports instead of wedging
    // runtime shutdown on the parked worker.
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
    assert_eq!(
        last.len(),
        2,
        "both payments' addresses persist as taken: {last:?}"
    );
    assert!(last.contains(&reserved));
}

#[tokio::test]
async fn should_keep_an_address_paid_during_a_prepared_send_after_a_rejection() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xDD, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);

    // Learn the address the payment will take, then prepare it for real
    // on a core whose broadcaster stages the foreign payment.
    let probe = iw
        .dashpay()
        .prepare_payment(
            &accepting,
            &owner_id,
            &contact_id,
            50_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    let address = dashcore::Address::from_script(
        &payment_script(probe.transaction(), 50_000),
        Network::Testnet,
    )
    .unwrap();
    iw.dashpay().abandon_prepared_payment(probe).await;

    let racing = core_with(
        wallet_arc.core(),
        ForeignPaymentThenRejectBroadcaster {
            manager: Arc::clone(&manager),
            wallet_id,
            owner_id,
            contact_id,
            address: address.clone(),
        },
    );
    let prepared = iw
        .dashpay()
        .prepare_payment(
            &racing,
            &owner_id,
            &contact_id,
            50_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .unwrap_err();
    std::assert_matches!(
        err,
        PlatformWalletError::TransactionBroadcast(_),
        "got {err:?}"
    );
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
        vec![0]
    );
    // The observation stores no contact pool, so settle must: the last
    // stored snapshot shows the address used.
    let stored_used = persister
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
    let next = iw
        .dashpay()
        .prepare_payment(
            &accepting,
            &owner_id,
            &contact_id,
            50_000,
            None,
            &signer,
            &provider,
        )
        .await
        .expect("the rejection released the inputs");
    assert_ne!(
        payment_script(next.transaction(), 50_000),
        address.script_pubkey()
    );
    iw.dashpay().abandon_prepared_payment(next).await;
}

#[tokio::test]
async fn should_keep_an_address_paid_during_send_payment_after_a_rejection() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xDE, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);

    let address = next_send_address(iw, &accepting, owner_id, contact_id).await;

    let racing = with_identity_broadcaster(
        iw,
        ForeignPaymentThenRejectBroadcaster {
            manager: Arc::clone(&manager),
            wallet_id,
            owner_id,
            contact_id,
            address: address.clone(),
        },
    );
    let err = racing
        .dashpay()
        .send_payment(&owner_id, &contact_id, 50_000, None, &signer, &provider)
        .await
        .unwrap_err();
    std::assert_matches!(
        err,
        PlatformWalletError::TransactionBroadcast(_),
        "got {err:?}"
    );
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
        vec![0]
    );
    let stored_used = persister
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
    let next = iw
        .dashpay()
        .prepare_payment(
            &accepting,
            &owner_id,
            &contact_id,
            50_000,
            None,
            &signer,
            &provider,
        )
        .await
        .expect("the rejection released the inputs");
    assert_ne!(
        payment_script(next.transaction(), 50_000),
        address.script_pubkey()
    );
    iw.dashpay().abandon_prepared_payment(next).await;
}

/// The address `send_payment` would pay, learned from a prepare that is
/// abandoned at once.
async fn next_send_address(
    iw: &IdentityWallet<SpvBroadcaster>,
    core: &CoreWallet<AcceptingBroadcaster>,
    owner_id: Identifier,
    contact_id: Identifier,
) -> dashcore::Address {
    let (signer, provider) = test_signer_and_provider();
    let probe = iw
        .dashpay()
        .prepare_payment(
            core,
            &owner_id,
            &contact_id,
            50_000,
            None,
            &signer,
            &provider,
        )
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

/// Make resident a mempool record paying `paid` on the contact's external
/// account, leaving the address available — another device's payment the
/// pool never marked.
async fn plant_resident_contact_payment(
    iw: &IdentityWallet<SpvBroadcaster>,
    wallet_id: WalletId,
    owner_id: Identifier,
    contact_id: Identifier,
    paid: &dashcore::Address,
) {
    let mut wm = iw.core.wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
    let account = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get_mut(&DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner_id.to_buffer(),
            friend_identity_id: contact_id.to_buffer(),
        })
        .unwrap();
    let record = tx_record_with_outputs(
        key_wallet::transaction_checking::TransactionContext::Mempool,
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
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    // One coin, so the retry proves the inputs were released.
    fund_bip44_account_0(&manager, wallet_id, 0xDF, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
    let address = next_send_address(iw, &accepting, owner_id, contact_id).await;

    let iw_send = with_accepting_broadcaster(iw);
    *persister.fail_stores.lock().unwrap() = true;
    let err = iw_send
        .dashpay()
        .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
        .await
        .expect_err("an unstored reservation must not be broadcast");
    *persister.fail_stores.lock().unwrap() = false;
    std::assert_matches!(err, PlatformWalletError::PersisterStore(_), "got {err:?}");
    assert_eq!(
        next_send_address(iw, &accepting, owner_id, contact_id).await,
        address
    );

    iw_send
        .dashpay()
        .send_payment(&owner_id, &contact_id, 100_000, None, &signer, &provider)
        .await
        .expect("the failed send released the only coin");
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
        vec![0]
    );
}

#[tokio::test]
async fn should_skip_an_available_address_a_record_pays_in_send_payment() {
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xE0, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
    let paid = next_send_address(iw, &accepting, owner_id, contact_id).await;
    plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &paid).await;

    let iw_send = with_accepting_broadcaster(iw);
    iw_send
        .dashpay()
        .send_payment(&owner_id, &contact_id, 50_000, None, &signer, &provider)
        .await
        .unwrap();
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
        vec![0, 1]
    );
}

#[tokio::test]
async fn should_skip_an_available_address_a_record_pays_in_prepare_payment() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xE4, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
    let paid = next_send_address(iw, &accepting, owner_id, contact_id).await;
    plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &paid).await;
    persister.stores.lock().unwrap().clear();

    let prepared = iw
        .dashpay()
        .prepare_payment(
            &accepting,
            &owner_id,
            &contact_id,
            50_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    assert_ne!(
        payment_script(prepared.transaction(), 50_000),
        paid.script_pubkey()
    );
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
        vec![0]
    );
    let stored_used = persister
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

/// The contact external address at `index`, from the derived pool.
async fn external_address_at(
    iw: &IdentityWallet<SpvBroadcaster>,
    wallet_id: WalletId,
    owner_id: Identifier,
    contact_id: Identifier,
    index: u32,
) -> dashcore::Address {
    let wm = iw.core.wallet_manager.read().await;
    wm.get_wallet_info(&wallet_id)
        .unwrap()
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .get(&DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: owner_id.to_buffer(),
            friend_identity_id: contact_id.to_buffer(),
        })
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
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xE7, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
    let _ = next_send_address(iw, &accepting, owner_id, contact_id).await;
    for index in [0, 1] {
        let paid = external_address_at(iw, wallet_id, owner_id, contact_id, index).await;
        plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &paid).await;
    }
    let third = external_address_at(iw, wallet_id, owner_id, contact_id, 2).await;

    let prepared = iw
        .dashpay()
        .prepare_payment(
            &accepting,
            &owner_id,
            &contact_id,
            50_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    assert_eq!(
        payment_script(prepared.transaction(), 50_000),
        third.script_pubkey()
    );
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
        vec![0, 1]
    );
    iw.dashpay().abandon_prepared_payment(prepared).await;
}

#[tokio::test]
async fn should_not_mark_a_paid_address_beyond_the_next_available_one() {
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xE8, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
    let first = next_send_address(iw, &accepting, owner_id, contact_id).await;
    let second = external_address_at(iw, wallet_id, owner_id, contact_id, 1).await;
    plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &second).await;

    let prepared = iw
        .dashpay()
        .prepare_payment(
            &accepting,
            &owner_id,
            &contact_id,
            50_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    assert_eq!(
        payment_script(prepared.transaction(), 50_000),
        first.script_pubkey()
    );
    assert!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id)
            .await
            .is_empty()
    );
    iw.dashpay().abandon_prepared_payment(prepared).await;
}

#[tokio::test]
async fn should_refuse_to_prepare_through_a_removed_wallets_core_handle() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xE9, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
    let paid = next_send_address(iw, &accepting, owner_id, contact_id).await;
    plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &paid).await;

    manager.remove_wallet(&wallet_id).await.unwrap();
    persister.stores.lock().unwrap().clear();
    let result = iw
        .dashpay()
        .prepare_payment(
            &accepting,
            &owner_id,
            &contact_id,
            50_000,
            None,
            &signer,
            &provider,
        )
        .await;
    assert!(result.is_err());
    let stored_pool = persister
        .stores
        .lock()
        .unwrap()
        .iter()
        .any(|(_, changeset)| !changeset.account_address_pools.is_empty());
    assert!(!stored_pool);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_hold_the_lifecycle_gate_through_a_send_payment_broadcast() {
    let (manager, _persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xEA, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let teardown_blocked = Arc::new(Mutex::new(None));
    let iw_send = with_identity_broadcaster(
        iw,
        TeardownProbeBroadcaster {
            generation: Arc::clone(wallet_arc.core().generation()),
            teardown_blocked: Arc::clone(&teardown_blocked),
        },
    );

    iw_send
        .dashpay()
        .send_payment(&owner_id, &contact_id, 50_000, None, &signer, &provider)
        .await
        .unwrap();
    assert_eq!(*teardown_blocked.lock().unwrap(), Some(true));
}

#[tokio::test]
async fn should_fail_the_prepare_when_an_address_found_paid_cannot_be_stored() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xE5, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
    let paid = next_send_address(iw, &accepting, owner_id, contact_id).await;
    plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &paid).await;

    *persister.fail_stores.lock().unwrap() = true;
    let err = iw
        .dashpay()
        .prepare_payment(
            &accepting,
            &owner_id,
            &contact_id,
            50_000,
            None,
            &signer,
            &provider,
        )
        .await
        .err()
        .expect("the evidence store fails the prepare");
    std::assert_matches!(err, PlatformWalletError::PersisterStore(_), "got {err:?}");
    *persister.fail_stores.lock().unwrap() = false;
    // Nothing was reserved: the whole balance can still be prepared.
    let full = iw
        .dashpay()
        .prepare_payment(
            &accepting,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    iw.dashpay().abandon_prepared_payment(full).await;
}

#[tokio::test]
async fn should_return_the_txid_when_send_payment_cannot_store_its_record() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xE6, 120_000).await;
    let (signer, provider) = test_signer_and_provider();

    *persister.fail_payment_records.lock().unwrap() = true;
    let (_txid, entry, _fee) = with_accepting_broadcaster(iw)
        .dashpay()
        .send_payment(&owner_id, &contact_id, 50_000, None, &signer, &provider)
        .await
        .expect("a broadcast payment is reported sent");
    assert_eq!(entry.amount_duffs, 50_000);
}

#[tokio::test]
async fn should_store_an_address_found_paid_even_when_the_send_build_fails() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xE1, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
    let paid = next_send_address(iw, &accepting, owner_id, contact_id).await;
    plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &paid).await;
    persister.stores.lock().unwrap().clear();

    let iw_send = with_accepting_broadcaster(iw);
    iw_send
        .dashpay()
        .send_payment(&owner_id, &contact_id, 10_000_000, None, &signer, &provider)
        .await
        .unwrap_err();
    let stored_used = persister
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
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xE3, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let accepting = core_with(wallet_arc.core(), AcceptingBroadcaster);
    let paid = next_send_address(iw, &accepting, owner_id, contact_id).await;
    plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &paid).await;

    *persister.fail_stores.lock().unwrap() = true;
    let err = with_accepting_broadcaster(iw)
        .dashpay()
        .send_payment(&owner_id, &contact_id, 10_000_000, None, &signer, &provider)
        .await
        .unwrap_err();
    *persister.fail_stores.lock().unwrap() = false;
    std::assert_matches!(err, PlatformWalletError::PersisterStore(_), "got {err:?}");
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
        vec![0]
    );
}

#[tokio::test]
async fn should_report_a_failed_store_when_a_prepared_payment_is_refused_on_a_paid_address() {
    let (manager, persister, wallet_id, owner_id, contact_id) =
        register_sender_and_external_account().await;
    let wallet_arc = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet_arc.identity();
    // One coin, so the retry proves the inputs were released.
    fund_bip44_account_0(&manager, wallet_id, 0xE2, 120_000).await;
    let (signer, provider) = test_signer_and_provider();
    let core = core_with(wallet_arc.core(), AcceptingBroadcaster);

    let prepared = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    let paid = dashcore::Address::from_script(
        &payment_script(prepared.transaction(), 100_000),
        Network::Testnet,
    )
    .unwrap();
    plant_resident_contact_payment(iw, wallet_id, owner_id, contact_id, &paid).await;
    *persister.fail_stores.lock().unwrap() = true;
    let err = iw
        .dashpay()
        .send_prepared_payment(prepared)
        .await
        .expect_err("a paid address must not be paid again");
    *persister.fail_stores.lock().unwrap() = false;
    std::assert_matches!(err, PlatformWalletError::PersisterStore(_), "got {err:?}");
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner_id, contact_id).await,
        vec![0]
    );
    let retry = iw
        .dashpay()
        .prepare_payment(
            &core,
            &owner_id,
            &contact_id,
            100_000,
            None,
            &signer,
            &provider,
        )
        .await
        .expect("the refused send released the only coin");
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
    use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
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

    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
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

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
    let signer = SeedSigner::new(*seed, Network::Testnet);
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
    std::assert_matches!(&err, PlatformWalletError::TransactionBuild(reason)
            if reason.to_lowercase().contains("insufficient"),
        "expected a funding shortfall, got {err:?}");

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
