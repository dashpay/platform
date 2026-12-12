//! Unified test harness for DashPay private contact request tests:
//! `Party`, `PrivateTestPersister`, `TestSigner`, `HookedCrypto`,
//! mock-SDK store/query helpers, and `#[cfg(feature = "shielded")] ExpiryFixture`.

#![allow(dead_code)]

use std::collections::BTreeMap;
#[cfg(feature = "shielded")]
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::dashpay::{
    PrivateContactRequest, PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
};
use dash_sdk::platform::private_document_entries::{
    PrivateDocumentEntries, PrivateDocumentEntriesQuery, PrivateDocumentEntry,
};
use dash_sdk::platform::private_document_scan::PrivateDocumentScan;
use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use dash_sdk::query_types::{Documents, IdentityContractNonceFetcher};
use dpp::address_funds::AddressWitness;
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::DataContract;
use dpp::data_contracts::SystemDataContract;
use dpp::document::{Document, DocumentV0, DocumentV0Getters};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::{BinaryData, Value};
use dpp::prelude::Identifier;
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::load_system_data_contract;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use key_wallet::bip32::{DerivationPath, ExtendedPubKey, KeyDerivationType};
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::Wallet;
use key_wallet::Network;
use secp256k1::{PublicKey, SecretKey};
use simple_signer::signer::SimpleSigner;
use tokio::sync::Notify;
use zeroize::Zeroizing;

#[cfg(feature = "shielded")]
use crate::changeset::ShieldedSyncStartState;
use crate::changeset::{
    ClientStartState, ClientWalletStartState, ContactChangeSet, IdentityManagerStartState,
    PersistenceCapabilities, PersistenceError, PersistenceErrorKind, PlatformWalletChangeSet,
    PlatformWalletPersistence, PrivateContactRequestsPosition,
};
use crate::error::{PlatformWalletError, SIGNER_KEY_UNAVAILABLE_PREFIX};
use crate::test_support::doubles::{NoopEventHandler, StaticContractProvider};
use crate::util::lock_unpoisoned;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::crypto::provider::{
    ContactCryptoProvider, ContactInfoOpened, ContactInfoSealed, SeedCryptoProvider,
};
use crate::wallet::identity::network::contact_requests::{
    sent_contact_request_query, AutoAcceptProofSource,
};
use crate::wallet::identity::network::contact_shielded_address::test_hooks::give_every_contact;
use crate::wallet::identity::network::private_contact_requests::PaymentStarted;
use crate::wallet::identity::network::private_documents::PrivateDocumentKeyPaths;
use crate::wallet::identity::network::{dashpay_contract, identity_auth_derivation_path_for_type};
#[cfg(feature = "shielded")]
use crate::wallet::identity::network::{
    derive_ecdsa_identity_auth_keypair_from_master, MASTER_KEY_INDEX,
};
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::types::dashpay::established_contact::EstablishedContact;
use crate::wallet::identity::ManagedIdentity;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWallet, WalletId};
#[cfg(feature = "shielded")]
use crate::wallet::shielded::coordinator::{
    private_payment_journal_snapshot, PrunedAnchorEvidence,
};
#[cfg(feature = "shielded")]
use crate::wallet::shielded::operations::arm_redrive_before_broadcast;
#[cfg(feature = "shielded")]
use crate::wallet::shielded::{
    shielded_identity_account_index, FileBackedShieldedStore, NetworkShieldedCoordinator,
    OrchardKeySet, PrivateContactPayment, PrivatePaymentRecord, ShieldedNote, ShieldedStore,
    SubwalletId,
};
use crate::PlatformWalletManager;

pub(super) const ALICE_PHRASE: &str = "abandon abandon abandon abandon abandon abandon abandon \
                                       abandon abandon abandon abandon about";
pub(super) const BOB_PHRASE: &str =
    "legal winner thank year wave sausage worth useful legal winner thank yellow";
pub(super) const CAROL_PHRASE: &str =
    "letter advice cage absurd amount doctor acoustic avoid letter advice cage above";

pub(super) const ALICE: [u8; 32] = [0xA1; 32];
pub(super) const BOB: [u8; 32] = [0xB1; 32];
pub(super) const CAROL: [u8; 32] = [0xC2; 32];

pub(super) const BLOCK_TIME_MS: u64 = 1_700_000_000_000;
pub(super) const SIGNING_KEY_ID: KeyID = 0;
pub(super) const ENCRYPTION_KEY_ID: KeyID = 1;
pub(super) const DECRYPTION_KEY_ID: KeyID = 2;
pub(super) const SECOND_SIGNING_KEY_ID: KeyID = 4;

pub(super) fn source_of<T>(
    result: &Result<T, PlatformWalletError>,
) -> Result<&T, &PlatformWalletError> {
    result
        .as_ref()
        .map_err(PlatformWalletError::dispatched_source)
}

pub(super) fn seed(phrase: &str) -> [u8; 64] {
    *Mnemonic::from_phrase(phrase)
        .expect("test mnemonic")
        .to_seed("")
}

pub(super) fn identity_secret_key(phrase: &str, key_id: KeyID) -> SecretKey {
    let wallet = Wallet::from_seed_bytes(
        seed(phrase),
        Network::Testnet,
        WalletAccountCreationOptions::None,
    )
    .expect("test wallet");
    let path = identity_auth_derivation_path_for_type(
        Network::Testnet,
        KeyDerivationType::ECDSA,
        0,
        key_id,
    )
    .expect("identity key path");
    let xprv = wallet
        .derive_extended_private_key(&path)
        .expect("identity key");
    SecretKey::from_secret_bytes(*xprv.private_key.to_bytes()).expect("secret key")
}

pub(super) fn identity(phrase: &str, id: [u8; 32]) -> Identity {
    let key = |key_id: KeyID, purpose: Purpose, security_level: SecurityLevel| {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: key_id,
            purpose,
            security_level,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(
                PublicKey::from_secret_key(&identity_secret_key(phrase, key_id))
                    .serialize()
                    .to_vec(),
            ),
            disabled_at: None,
        })
    };
    let keys = [
        key(SIGNING_KEY_ID, Purpose::AUTHENTICATION, SecurityLevel::HIGH),
        key(
            ENCRYPTION_KEY_ID,
            Purpose::ENCRYPTION,
            SecurityLevel::MEDIUM,
        ),
        key(
            DECRYPTION_KEY_ID,
            Purpose::DECRYPTION,
            SecurityLevel::MEDIUM,
        ),
    ];
    Identity::V0(IdentityV0 {
        id: Identifier::from(id),
        public_keys: keys.into_iter().map(|k| (k.id(), k)).collect(),
        balance: 0,
        revision: 0,
    })
}

pub(super) fn signer(phrase: &str, ident: &Identity) -> SimpleSigner {
    let mut s = SimpleSigner::default();
    s.add_identity_public_key(
        ident
            .get_public_key_by_id(SIGNING_KEY_ID)
            .expect("signing key")
            .clone(),
        identity_secret_key(phrase, SIGNING_KEY_ID).to_secret_bytes(),
    );
    s
}

pub(super) fn with_a_second_signing_key(phrase: &str, ident: &Identity) -> Identity {
    let mut ident = ident.clone();
    ident.add_public_key(IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: SECOND_SIGNING_KEY_ID,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: BinaryData::new(
            PublicKey::from_secret_key(&identity_secret_key(phrase, SECOND_SIGNING_KEY_ID))
                .serialize()
                .to_vec(),
        ),
        disabled_at: None,
    }));
    ident
}

pub(super) fn with_uncompressed_keys(ident: &Identity) -> Identity {
    Identity::V0(IdentityV0 {
        id: ident.id(),
        public_keys: ident
            .public_keys()
            .iter()
            .map(|(id, key)| {
                let mut key = key.clone();
                if key.key_type() == KeyType::ECDSA_SECP256K1 {
                    let pt = PublicKey::from_slice(key.data().as_slice()).expect("valid point");
                    key.set_data(BinaryData::new(pt.serialize_uncompressed().to_vec()));
                }
                (*id, key)
            })
            .collect(),
        balance: ident.balance(),
        revision: ident.revision(),
    })
}

pub(super) fn without_key(ident: &Identity, key_id: KeyID) -> Identity {
    Identity::V0(IdentityV0 {
        id: ident.id(),
        public_keys: ident
            .public_keys()
            .iter()
            .filter(|(id, _)| **id != key_id)
            .map(|(id, key)| (*id, key.clone()))
            .collect(),
        balance: ident.balance(),
        revision: ident.revision(),
    })
}

/// Bundled test participant (`alice`, `bob`, or `carol`).
pub(super) struct Party {
    pub(super) phrase: &'static str,
    pub(super) bytes: [u8; 32],
    pub(super) identity: Identity,
    pub(super) signer: SimpleSigner,
    pub(super) crypto: SeedCryptoProvider,
}

impl Party {
    pub(super) fn new(phrase: &'static str, bytes: [u8; 32]) -> Self {
        let ident = identity(phrase, bytes);
        let s = signer(phrase, &ident);
        let crypto = SeedCryptoProvider::from_seed(seed(phrase), Network::Testnet);
        Self {
            phrase,
            bytes,
            identity: ident,
            signer: s,
            crypto,
        }
    }

    pub(super) fn alice() -> Self {
        Self::new(ALICE_PHRASE, ALICE)
    }

    pub(super) fn bob() -> Self {
        Self::new(BOB_PHRASE, BOB)
    }

    pub(super) fn carol() -> Self {
        Self::new(CAROL_PHRASE, CAROL)
    }

    pub(super) fn id(&self) -> Identifier {
        self.identity.id()
    }
}

// ---------------------------------------------------------------------------
// Unified persister replacing NoPersistence / RecordingPersistence /
// SnapshotPersistence / BufferedPersistence / RetainingPersistence
// ---------------------------------------------------------------------------

pub(super) struct PrivateTestPersister {
    capabilities: PersistenceCapabilities,
    commits_inline: bool,
    buffered_mode: bool,
    stored: Mutex<Vec<PlatformWalletChangeSet>>,
    buffered: Mutex<Vec<PlatformWalletChangeSet>>,
    durable: Mutex<Vec<PlatformWalletChangeSet>>,
    start_state: Mutex<Option<ClientStartState>>,
    pub(super) positions_fail: AtomicBool,
    pub(super) accounts_fail: AtomicBool,
    pub(super) flush_fails: AtomicBool,
    pub(super) flush_fails_fatally: AtomicBool,
    pub(super) overtaken_by: Mutex<Option<WalletPersister>>,
}

impl PrivateTestPersister {
    /// Inline persister declaring `PRIVATE_CONTACT_SCAN_STATE_RESTART` (replaces `NoPersistence`).
    pub(super) fn inline() -> Arc<Self> {
        Arc::new(Self {
            capabilities: PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
            commits_inline: true,
            buffered_mode: false,
            stored: Mutex::default(),
            buffered: Mutex::default(),
            durable: Mutex::default(),
            start_state: Mutex::default(),
            positions_fail: AtomicBool::new(false),
            accounts_fail: AtomicBool::new(false),
            flush_fails: AtomicBool::new(false),
            flush_fails_fatally: AtomicBool::new(false),
            overtaken_by: Mutex::default(),
        })
    }

    /// Recording persister declaring `capabilities` (non-inline by default).
    pub(super) fn attesting(capabilities: PersistenceCapabilities) -> Arc<Self> {
        Arc::new(Self {
            capabilities,
            commits_inline: false,
            buffered_mode: false,
            stored: Mutex::default(),
            buffered: Mutex::default(),
            durable: Mutex::default(),
            start_state: Mutex::default(),
            positions_fail: AtomicBool::new(false),
            accounts_fail: AtomicBool::new(false),
            flush_fails: AtomicBool::new(false),
            flush_fails_fatally: AtomicBool::new(false),
            overtaken_by: Mutex::default(),
        })
    }

    /// Buffered persister moving changesets to `durable` on `flush`.
    pub(super) fn buffered() -> Arc<Self> {
        Arc::new(Self {
            capabilities: PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
            commits_inline: false,
            buffered_mode: true,
            stored: Mutex::default(),
            buffered: Mutex::default(),
            durable: Mutex::default(),
            start_state: Mutex::default(),
            positions_fail: AtomicBool::new(false),
            accounts_fail: AtomicBool::new(false),
            flush_fails: AtomicBool::new(false),
            flush_fails_fatally: AtomicBool::new(false),
            overtaken_by: Mutex::default(),
        })
    }

    /// Persister returning `state` on every `load`.
    pub(super) fn loading(
        capabilities: PersistenceCapabilities,
        state: ClientStartState,
    ) -> Arc<Self> {
        Arc::new(Self {
            capabilities,
            commits_inline: false,
            buffered_mode: false,
            stored: Mutex::default(),
            buffered: Mutex::default(),
            durable: Mutex::default(),
            start_state: Mutex::new(Some(state)),
            positions_fail: AtomicBool::new(false),
            accounts_fail: AtomicBool::new(false),
            flush_fails: AtomicBool::new(false),
            flush_fails_fatally: AtomicBool::new(false),
            overtaken_by: Mutex::default(),
        })
    }

    /// Persister holding only a retained private scan state record for a removed wallet.
    pub(super) fn retaining(
        wallet_id: WalletId,
        owner: Identifier,
        capabilities: PersistenceCapabilities,
    ) -> Arc<Self> {
        let mut state = ClientStartState::default();
        state.retained_private_contact_scan_states.insert(
            wallet_id,
            BTreeMap::from([(
                owner,
                PrivateContactRequestsPosition {
                    position: 7,
                    key_fingerprint: [0x5C; 32],
                    private_payments_unresolved: true,
                },
            )]),
        );
        Self::loading(capabilities, state)
    }

    pub(super) fn stored(&self) -> Vec<PlatformWalletChangeSet> {
        lock_unpoisoned(&self.stored).clone()
    }

    pub(super) fn durable(&self) -> Vec<PlatformWalletChangeSet> {
        lock_unpoisoned(&self.durable).clone()
    }

    pub(super) fn contacts(&self) -> Vec<ContactChangeSet> {
        lock_unpoisoned(&self.stored)
            .iter()
            .filter_map(|cs| cs.contacts.clone())
            .collect()
    }

    pub(super) fn last_marker(&self, owner: &Identifier) -> Option<bool> {
        last_marker(&lock_unpoisoned(&self.stored), owner)
    }

    pub(super) fn last_durable_marker(&self, owner: &Identifier) -> Option<bool> {
        last_marker(&lock_unpoisoned(&self.durable), owner)
    }

    pub(super) fn positions_stored(&self, owner: &Identifier) -> usize {
        lock_unpoisoned(&self.stored)
            .iter()
            .filter(|cs| {
                cs.contacts
                    .as_ref()
                    .is_some_and(|c| c.private_contact_requests_positions.contains_key(owner))
            })
            .count()
    }
}

pub(super) fn last_marker(stored: &[PlatformWalletChangeSet], owner: &Identifier) -> Option<bool> {
    stored
        .iter()
        .rev()
        .filter_map(|cs| cs.contacts.as_ref())
        .find_map(|c| c.private_contact_requests_positions.get(owner))
        .map(|pos| pos.private_payments_unresolved)
}

impl PlatformWalletPersistence for PrivateTestPersister {
    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.capabilities
    }

    fn store_commits_inline(&self) -> bool {
        self.commits_inline
    }

    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if self.positions_fail.load(Ordering::SeqCst)
            && changeset
                .contacts
                .as_ref()
                .is_some_and(|c| !c.private_contact_requests_positions.is_empty())
        {
            return Err(PersistenceError::backend("the disk is full"));
        }
        if self.accounts_fail.load(Ordering::SeqCst) && !changeset.account_registrations.is_empty()
        {
            return Err(PersistenceError::backend("the disk is full"));
        }
        if self.buffered_mode {
            lock_unpoisoned(&self.buffered).push(changeset.clone());
        }
        lock_unpoisoned(&self.stored).push(changeset);
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        let overtaking = lock_unpoisoned(&self.overtaken_by).take();
        if let Some(persister) = overtaking {
            self.flush_fails_fatally.store(true, Ordering::SeqCst);
            let overtook = persister.flush();
            self.flush_fails_fatally.store(false, Ordering::SeqCst);
            assert!(overtook.is_err_and(|e| !e.is_transient()));
            return Ok(());
        }
        if self.flush_fails.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Transient,
                "the disk is busy",
            ));
        }
        if self.flush_fails_fatally.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend("the database is corrupt"));
        }
        if self.buffered_mode {
            let mut buf = lock_unpoisoned(&self.buffered);
            lock_unpoisoned(&self.durable).extend(buf.drain(..));
        }
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(lock_unpoisoned(&self.start_state)
            .as_ref()
            .map(clone_start_state)
            .unwrap_or_default())
    }
}

fn clone_start_state(state: &ClientStartState) -> ClientStartState {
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

/// Build a reloadable `PrivateTestPersister` capturing `wallet`'s state for `owner`.
pub(super) async fn snapshot_persister(
    wallet: &PlatformWallet,
    owner: &Identifier,
    capabilities: PersistenceCapabilities,
    unresolved_override: Option<bool>,
    #[cfg(feature = "shielded")] fvk_phrase: Option<&str>,
) -> Arc<PrivateTestPersister> {
    let iw = wallet.identity();
    let wm = iw.wallet_manager.read().await;
    let wallet_id = wallet.wallet_id();
    let info = wm.get_wallet_info(&wallet_id).expect("wallet info");
    let mut managed = info
        .identity_manager
        .managed_identity(owner)
        .expect("owner")
        .clone();
    if let Some(unresolved) = unresolved_override {
        managed.apply_private_contact_requests_position(PrivateContactRequestsPosition {
            private_payments_unresolved: unresolved,
            ..managed.private_contact_requests_position_record()
        });
    }
    let mut wallet_identities = BTreeMap::new();
    wallet_identities.insert(wallet_id, BTreeMap::from([(0u32, managed)]));
    let mut wallets = BTreeMap::new();
    wallets.insert(
        wallet_id,
        ClientWalletStartState {
            wallet: wm.get_wallet(&wallet_id).expect("wallet").clone(),
            wallet_info: info.core_wallet.clone(),
            identity_manager: IdentityManagerStartState {
                wallet_identities,
                ..Default::default()
            },
            unused_asset_locks: BTreeMap::new(),
            unconfirmed_outgoing_txs: Vec::new(),
            dashpay_backfill: Default::default(),
            funding_issuance_floors: Default::default(),
        },
    );
    #[allow(unused_mut)]
    let mut state = ClientStartState {
        wallets,
        ..Default::default()
    };
    #[cfg(feature = "shielded")]
    if let Some(phrase) = fvk_phrase {
        let fvk = OrchardKeySet::from_seed(&seed(phrase), Network::Testnet, 0)
            .expect("shielded keys")
            .viewing_keys()
            .to_fvk_bytes();
        state
            .shielded
            .viewing_keys
            .insert(SubwalletId::new(wallet_id, 0), fvk.to_vec());
    }
    PrivateTestPersister::loading(capabilities, state)
}

pub(super) async fn scan_state_snapshot(
    wallet: &PlatformWallet,
    owner: &Identifier,
    unresolved: bool,
) -> Arc<PrivateTestPersister> {
    snapshot_persister(
        wallet,
        owner,
        PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        Some(unresolved),
        #[cfg(feature = "shielded")]
        None,
    )
    .await
}

#[cfg(feature = "shielded")]
pub(super) async fn shielded_snapshot(
    wallet: &PlatformWallet,
    owner: &Identifier,
    phrase: &str,
) -> Arc<PrivateTestPersister> {
    snapshot_persister(
        wallet,
        owner,
        PersistenceCapabilities::SHIELDED_FVK_RESTART,
        None,
        Some(phrase),
    )
    .await
}

// ---------------------------------------------------------------------------
// Unified TestSigner replacing StalledSigner / CountingSigner / ParkedSigner /
// RekeyingSigner / FirstSigningKeyUnavailable
// ---------------------------------------------------------------------------

pub(super) enum SignBehavior {
    Normal,
    Stall(Arc<AtomicBool>),
    Park {
        entered: Arc<Notify>,
        release: Arc<Notify>,
    },
    FirstKeyUnavailable {
        asked: Arc<Mutex<Vec<KeyID>>>,
        disables: Option<(Arc<PlatformWallet>, Identifier, KeyID)>,
        replaces: Option<Arc<PlatformWallet>>,
    },
    #[cfg(feature = "shielded")]
    RekeyOnFirstSign {
        wallet: Arc<PlatformWallet>,
        rekeyed: AtomicBool,
    },
}

pub(super) struct TestSigner {
    inner: SimpleSigner,
    signed: Arc<AtomicUsize>,
    accept_all_keys: bool,
    behavior: SignBehavior,
}

impl std::fmt::Debug for TestSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestSigner").finish_non_exhaustive()
    }
}

impl TestSigner {
    pub(super) fn counting(phrase: &str, ident: &Identity) -> (Self, Arc<AtomicUsize>) {
        let signed = Arc::new(AtomicUsize::new(0));
        (
            Self {
                inner: signer(phrase, ident),
                signed: Arc::clone(&signed),
                accept_all_keys: false,
                behavior: SignBehavior::Normal,
            },
            signed,
        )
    }

    pub(super) fn stalled(phrase: &str, ident: &Identity) -> (Self, Arc<AtomicBool>) {
        let asked = Arc::new(AtomicBool::new(false));
        (
            Self {
                inner: signer(phrase, ident),
                signed: Arc::new(AtomicUsize::new(0)),
                accept_all_keys: false,
                behavior: SignBehavior::Stall(Arc::clone(&asked)),
            },
            asked,
        )
    }

    pub(super) fn parked(
        phrase: &str,
        ident: &Identity,
        entered: Arc<Notify>,
        release: Arc<Notify>,
    ) -> Self {
        Self {
            inner: signer(phrase, ident),
            signed: Arc::new(AtomicUsize::new(0)),
            accept_all_keys: false,
            behavior: SignBehavior::Park { entered, release },
        }
    }

    pub(super) fn first_key_unavailable(
        phrase: &str,
        ident: &Identity,
        disables: Option<(Arc<PlatformWallet>, Identifier, KeyID)>,
        replaces: Option<Arc<PlatformWallet>>,
    ) -> (Self, Arc<Mutex<Vec<KeyID>>>) {
        let mut inner = signer(phrase, ident);
        inner.add_identity_public_key(
            ident
                .get_public_key_by_id(SECOND_SIGNING_KEY_ID)
                .expect("second signing key")
                .clone(),
            identity_secret_key(phrase, SECOND_SIGNING_KEY_ID).to_secret_bytes(),
        );
        let asked = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                inner,
                signed: Arc::new(AtomicUsize::new(0)),
                accept_all_keys: true,
                behavior: SignBehavior::FirstKeyUnavailable {
                    asked: Arc::clone(&asked),
                    disables,
                    replaces,
                },
            },
            asked,
        )
    }

    #[cfg(feature = "shielded")]
    pub(super) fn rekeying(phrase: &str, ident: &Identity, wallet: Arc<PlatformWallet>) -> Self {
        Self {
            inner: signer(phrase, ident),
            signed: Arc::new(AtomicUsize::new(0)),
            accept_all_keys: false,
            behavior: SignBehavior::RekeyOnFirstSign {
                wallet,
                rekeyed: AtomicBool::new(false),
            },
        }
    }
}

#[async_trait::async_trait]
impl dpp::identity::signer::Signer<IdentityPublicKey> for TestSigner {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        self.signed.fetch_add(1, Ordering::SeqCst);
        match &self.behavior {
            SignBehavior::Normal => self.inner.sign(key, data).await,
            SignBehavior::Stall(asked) => {
                asked.store(true, Ordering::SeqCst);
                std::future::pending().await
            }
            SignBehavior::Park { entered, release } => {
                entered.notify_one();
                release.notified().await;
                self.inner.sign(key, data).await
            }
            SignBehavior::FirstKeyUnavailable {
                asked,
                disables,
                replaces,
            } => {
                lock_unpoisoned(asked).push(key.id());
                if key.id() == SIGNING_KEY_ID {
                    if let Some((wallet, identity_id, disables_id)) = disables {
                        let iw = wallet.identity();
                        let mut wm = iw.wallet_manager.write().await;
                        wm.get_wallet_info_mut(&wallet.wallet_id())
                            .expect("wallet info")
                            .identity_manager
                            .managed_identity_mut(identity_id)
                            .expect("identity")
                            .identity
                            .public_keys_mut()
                            .get_mut(disables_id)
                            .expect("key")
                            .set_disabled_at(1);
                    }
                    if let Some(wallet) = replaces {
                        let iw = wallet.identity();
                        let mut wm = iw.wallet_manager.write().await;
                        wm.get_wallet_info_mut(&wallet.wallet_id())
                            .expect("wallet info")
                            .generation = Arc::new(WalletGeneration::new());
                    }
                    return Err(ProtocolError::Generic(format!(
                        "{SIGNER_KEY_UNAVAILABLE_PREFIX}the stored private key is not key {}'s",
                        key.id()
                    )));
                }
                self.inner.sign(key, data).await
            }
            #[cfg(feature = "shielded")]
            SignBehavior::RekeyOnFirstSign { wallet, rekeyed } => {
                if !rekeyed.swap(true, Ordering::SeqCst) {
                    let account = shielded_identity_account_index(0).expect("identity account");
                    let other =
                        OrchardKeySet::from_seed(&seed(BOB_PHRASE), Network::Testnet, account)
                            .expect("other keys")
                            .viewing_keys();
                    wallet
                        .shielded_keys
                        .write()
                        .await
                        .as_mut()
                        .expect("bound")
                        .insert(account, other);
                }
                self.inner.sign(key, data).await
            }
        }
    }

    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.inner.sign_create_witness(key, data).await
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.accept_all_keys || self.inner.can_sign_with(key)
    }
}

// ---------------------------------------------------------------------------
// HookedCrypto
// ---------------------------------------------------------------------------

pub(super) type Hook = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

pub(super) struct HookedCrypto {
    inner: SeedCryptoProvider,
    pub(super) before_receiving_xpub: Option<Hook>,
    pub(super) before_scan: Option<Hook>,
    pub(super) before_page_scan: Option<Hook>,
    pub(super) scan_calls: Arc<AtomicUsize>,
}

impl HookedCrypto {
    pub(super) fn new(phrase: &str) -> Self {
        Self {
            inner: SeedCryptoProvider::from_seed(seed(phrase), Network::Testnet),
            before_receiving_xpub: None,
            before_scan: None,
            before_page_scan: None,
            scan_calls: Arc::new(AtomicUsize::new(0)),
        }
    }
}

pub(super) fn pause_on_call(call: usize, reached: Arc<Notify>, release: Arc<Notify>) -> Hook {
    let runs = Arc::new(AtomicUsize::new(0));
    Arc::new(move || {
        let (reached, release, runs) = (
            Arc::clone(&reached),
            Arc::clone(&release),
            Arc::clone(&runs),
        );
        Box::pin(async move {
            if runs.fetch_add(1, Ordering::SeqCst) + 1 == call {
                reached.notify_one();
                release.notified().await;
            }
        })
    })
}

#[async_trait::async_trait]
impl ContactCryptoProvider for HookedCrypto {
    async fn receiving_xpub(
        &self,
        path: &DerivationPath,
    ) -> Result<ExtendedPubKey, PlatformWalletError> {
        if let Some(hook) = &self.before_receiving_xpub {
            hook().await;
        }
        self.inner.receiving_xpub(path).await
    }

    async fn ecdh_shared_secret(
        &self,
        path: &DerivationPath,
        peer: &PublicKey,
    ) -> Result<Zeroizing<[u8; 32]>, PlatformWalletError> {
        self.inner.ecdh_shared_secret(path, peer).await
    }

    async fn export_auto_accept_private_key(
        &self,
        path: &DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError> {
        self.inner.export_auto_accept_private_key(path).await
    }

    async fn account_reference(
        &self,
        path: &DerivationPath,
        compact_xpub: &[u8],
        account_index: u32,
        version: u32,
    ) -> Result<u32, PlatformWalletError> {
        self.inner
            .account_reference(path, compact_xpub, account_index, version)
            .await
    }

    async fn unmask_account_reference(
        &self,
        path: &DerivationPath,
        compact_xpub: &[u8],
        account_reference: u32,
    ) -> Result<(u32, u32), PlatformWalletError> {
        self.inner
            .unmask_account_reference(path, compact_xpub, account_reference)
            .await
    }

    async fn contact_info_seal(
        &self,
        root_path: &DerivationPath,
        derivation_index: u32,
        contact_id: &[u8; 32],
        private_data_plaintext: &[u8],
        private_data_iv: &[u8; 16],
    ) -> Result<ContactInfoSealed, PlatformWalletError> {
        self.inner
            .contact_info_seal(
                root_path,
                derivation_index,
                contact_id,
                private_data_plaintext,
                private_data_iv,
            )
            .await
    }

    async fn contact_info_open(
        &self,
        root_path: &DerivationPath,
        derivation_index: u32,
        enc_to_user_id: &[u8; 32],
        private_data_blob: &[u8],
    ) -> Result<ContactInfoOpened, PlatformWalletError> {
        self.inner
            .contact_info_open(
                root_path,
                derivation_index,
                enc_to_user_id,
                private_data_blob,
            )
            .await
    }

    async fn scan_private_document_page(
        &self,
        keys: &PrivateDocumentKeyPaths,
        data_contract_id: Identifier,
        document_type_name: &str,
        start_position: u64,
        page: &PrivateDocumentEntries,
    ) -> Result<PrivateDocumentScan, PlatformWalletError> {
        if let Some(hook) = &self.before_page_scan {
            hook().await;
        }
        self.inner
            .scan_private_document_page(
                keys,
                data_contract_id,
                document_type_name,
                start_position,
                page,
            )
            .await
    }

    async fn scan_private_document_pages(
        &self,
        keys: &PrivateDocumentKeyPaths,
        data_contract_id: Identifier,
        document_type_name: &str,
        pages: &[(u64, &PrivateDocumentEntries)],
    ) -> Result<Vec<PrivateDocumentScan>, PlatformWalletError> {
        self.scan_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(hook) = &self.before_scan {
            hook().await;
        }
        self.inner
            .scan_private_document_pages(keys, data_contract_id, document_type_name, pages)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn seal_private_contact_request(
        &self,
        sender_encryption_key_path: &DerivationPath,
        dashpay_contract: &DataContract,
        sender: &Identity,
        sender_encryption_key_id: KeyID,
        signing_key_id: KeyID,
        signature: &[u8; 65],
        recipient: &Identity,
        recipient_key_id: KeyID,
        request: &PrivateContactRequest,
        esk_seed: &[u8; 32],
        platform_version: &PlatformVersion,
    ) -> Result<BinaryData, PlatformWalletError> {
        self.inner
            .seal_private_contact_request(
                sender_encryption_key_path,
                dashpay_contract,
                sender,
                sender_encryption_key_id,
                signing_key_id,
                signature,
                recipient,
                recipient_key_id,
                request,
                esk_seed,
                platform_version,
            )
            .await
    }
}

// ---------------------------------------------------------------------------
// Mock SDK & wallet builders
// ---------------------------------------------------------------------------

pub(super) async fn dashpay_sdk(
    known: &[&Identity],
    entries: Vec<Vec<u8>>,
    platform_version: &'static PlatformVersion,
    verified_network: Option<u32>,
) -> dash_sdk::Sdk {
    let contract = Arc::new(
        load_system_data_contract(SystemDataContract::Dashpay, platform_version)
            .expect("bundled DashPay"),
    );
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(platform_version)
        .with_context_provider(StaticContractProvider::new().with_contract(Arc::clone(&contract)))
        .build()
        .expect("mock sdk");
    if let Some(verified) = verified_network {
        sdk.mock_verified_protocol_version(verified)
            .expect("mock sdk");
    }
    sdk.mock()
        .expect_fetch(contract.id(), Some((*contract).clone()))
        .await
        .expect("DashPay expectation");
    for ident in known {
        sdk.mock()
            .expect_fetch(ident.id(), Some((*ident).clone()))
            .await
            .expect("identity expectation");
    }
    expect_store_from(&mut sdk, 0, entries).await;
    sdk
}

pub(super) async fn wallet(
    phrase: &str,
    own: &Identity,
    known: &[&Identity],
    entries: Vec<Vec<u8>>,
) -> (
    PlatformWalletManager<PrivateTestPersister>,
    Arc<PlatformWallet>,
) {
    wallet_on(PrivateTestPersister::inline(), phrase, own, known, entries).await
}

pub(super) async fn wallet_on<P: PlatformWalletPersistence + 'static>(
    persistence: Arc<P>,
    phrase: &str,
    own: &Identity,
    known: &[&Identity],
    entries: Vec<Vec<u8>>,
) -> (PlatformWalletManager<P>, Arc<PlatformWallet>) {
    wallet_at(
        persistence,
        phrase,
        own,
        known,
        entries,
        PlatformVersion::latest(),
        None,
    )
    .await
}

pub(super) async fn wallet_at<P: PlatformWalletPersistence + 'static>(
    persistence: Arc<P>,
    phrase: &str,
    own: &Identity,
    known: &[&Identity],
    entries: Vec<Vec<u8>>,
    platform_version: &'static PlatformVersion,
    verified_network: Option<u32>,
) -> (PlatformWalletManager<P>, Arc<PlatformWallet>) {
    let sdk = dashpay_sdk(known, entries, platform_version, verified_network).await;
    let manager =
        PlatformWalletManager::new(Arc::new(sdk), persistence, Arc::new(NoopEventHandler));
    let wallet = create_holding(&manager, phrase, own).await;
    #[cfg(feature = "shielded")]
    wallet.persister().private_payments_restored();
    (manager, wallet)
}

pub(super) async fn manager_on<P: PlatformWalletPersistence + 'static>(
    persistence: Arc<P>,
) -> PlatformWalletManager<P> {
    let (alice, bob) = (identity(ALICE_PHRASE, ALICE), identity(BOB_PHRASE, BOB));
    PlatformWalletManager::new(
        Arc::new(dashpay_sdk(&[&alice, &bob], vec![], PlatformVersion::latest(), None).await),
        persistence,
        Arc::new(NoopEventHandler),
    )
}

pub(super) async fn create_holding<P: PlatformWalletPersistence + 'static>(
    manager: &PlatformWalletManager<P>,
    phrase: &str,
    own: &Identity,
) -> Arc<PlatformWallet> {
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed(phrase),
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("wallet");
    let iw = wallet.identity();
    let mut wm = iw.wallet_manager.write().await;
    wm.get_wallet_info_mut(&wallet.wallet_id())
        .expect("wallet info")
        .identity_manager
        .add_identity(own.clone(), 0, wallet.wallet_id(), &iw.persister)
        .expect("own identity");
    drop(wm);
    wallet
}

// ---------------------------------------------------------------------------
// Store & query helpers
// ---------------------------------------------------------------------------

pub(super) fn store_page(start: u64, entries: Vec<Vec<u8>>) -> PrivateDocumentEntries {
    let total_count = start + entries.len() as u64;
    PrivateDocumentEntries {
        chunk_power: None,
        entries: entries
            .into_iter()
            .zip(start..)
            .map(|(data, position)| PrivateDocumentEntry {
                position,
                block_height: 0,
                block_time_ms: BLOCK_TIME_MS,
                data,
            })
            .collect(),
        total_count,
    }
}

pub(super) async fn publish(wallet: &PlatformWallet, start: u64, entries: Vec<Vec<u8>>) {
    let mut sdk = (*wallet.identity().sdk).clone();
    expect_store_from(&mut sdk, start, entries).await;
}

pub(super) async fn expect_store_from(sdk: &mut dash_sdk::Sdk, start: u64, entries: Vec<Vec<u8>>) {
    let contract = dashpay_contract().expect("bundled DashPay");
    let mut mock = sdk.mock();
    for offset in 0..=entries.len() {
        let from = start + offset as u64;
        let query = PrivateDocumentEntriesQuery::new(
            contract.id(),
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            from,
        );
        mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query.clone())
            .await;
        mock.expect_fetch(query, Some(store_page(from, entries[offset..].to_vec())))
            .await
            .expect("page expectation");
    }
}

pub(super) async fn serve_pages(
    wallet: &PlatformWallet,
    base: u64,
    pages: Vec<(u64, Vec<Vec<u8>>, u64, u64)>,
) {
    let contract = dashpay_contract().expect("bundled DashPay");
    let mut sdk = (*wallet.identity().sdk).clone();
    let mut mock = sdk.mock();
    mock.set_response_height(base);
    for (start, entries, total, height) in pages {
        let query = PrivateDocumentEntriesQuery::new(
            contract.id(),
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            start,
        );
        let mut page = store_page(start, entries);
        page.chunk_power = Some(1);
        page.total_count = total;
        mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query.clone())
            .await;
        mock.expect_fetch(query.clone(), Some(page))
            .await
            .expect("page expectation");
        mock.set_response_height_for::<PrivateDocumentEntries, _>(query, height);
    }
}

pub(super) async fn serve_chunks(wallet: &PlatformWallet, total: u64, chunks: &[(u64, u64)]) {
    let contract = dashpay_contract().expect("bundled DashPay");
    let mut sdk = (*wallet.identity().sdk).clone();
    let mut mock = sdk.mock();
    for &(start, height) in chunks {
        let query = PrivateDocumentEntriesQuery::new(
            contract.id(),
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            start,
        );
        let mut page = store_page(start, vec![vec![0xA0 + start as u8; 589]; 2]);
        page.chunk_power = Some(1);
        page.total_count = total;
        mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query.clone())
            .await;
        mock.expect_fetch(query.clone(), Some(page))
            .await
            .expect("page expectation");
        mock.set_response_height_for::<PrivateDocumentEntries, _>(query, height);
    }
}

pub(super) async fn publish_chunked(
    wallet: &PlatformWallet,
    entries: &[Vec<u8>],
    chunk_size: usize,
) {
    let total = entries.len() as u64;
    let contract = dashpay_contract().expect("bundled DashPay");
    let mut sdk = (*wallet.identity().sdk).clone();
    let mut mock = sdk.mock();
    for (index, chunk) in entries.chunks(chunk_size).enumerate() {
        let start = (index * chunk_size) as u64;
        let mut page = store_page(start, chunk.to_vec());
        page.total_count = total;
        let query = PrivateDocumentEntriesQuery::new(
            contract.id(),
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            start,
        );
        mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query.clone())
            .await;
        mock.expect_fetch(query, Some(page))
            .await
            .expect("page expectation");
    }
}

pub(super) fn append_entry(
    wallet: &Arc<PlatformWallet>,
    start: u64,
    before: Vec<Vec<u8>>,
    kept: &Arc<Mutex<Vec<BinaryData>>>,
) -> impl FnOnce(
    BinaryData,
    PaymentStarted,
)
    -> Pin<Box<dyn Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send>>
       + Send {
    let wallet = Arc::clone(wallet);
    let kept = Arc::clone(kept);
    move |entry, started| {
        started.mark();
        Box::pin(async move {
            let mut entries = before;
            entries.push(entry.to_vec());
            publish(&wallet, start, entries).await;
            lock_unpoisoned(&kept).push(entry);
            Ok(ResponseMetadata {
                time_ms: BLOCK_TIME_MS,
                ..Default::default()
            })
        })
    }
}

pub(super) fn keep_entry(
    kept: &Arc<Mutex<Vec<BinaryData>>>,
) -> impl FnOnce(
    BinaryData,
    PaymentStarted,
) -> std::future::Ready<Result<ResponseMetadata, PlatformWalletError>>
       + Send {
    let kept = Arc::clone(kept);
    move |entry, started| {
        started.mark();
        lock_unpoisoned(&kept).push(entry);
        std::future::ready(Ok(ResponseMetadata {
            time_ms: BLOCK_TIME_MS,
            ..Default::default()
        }))
    }
}

pub(super) fn no_payment(
    _: BinaryData,
    _: PaymentStarted,
) -> std::future::Ready<Result<ResponseMetadata, PlatformWalletError>> {
    panic!("nothing is paid")
}

pub(super) async fn managed<R>(
    wallet: &PlatformWallet,
    identity_id: [u8; 32],
    read: impl FnOnce(&ManagedIdentity) -> R,
) -> R {
    let iw = wallet.identity();
    let wm = iw.wallet_manager.read().await;
    let m = wm
        .get_wallet_info(&wallet.wallet_id())
        .expect("wallet info")
        .identity_manager
        .managed_identity(&Identifier::from(identity_id))
        .expect("managed identity");
    read(m)
}

pub(super) async fn pending_to(
    wallet: &PlatformWallet,
    identity_id: [u8; 32],
    recipient: &Identity,
) -> bool {
    managed(wallet, identity_id, |m| {
        m.dashpay().private_reply_pending(&recipient.id())
    })
    .await
}

pub(super) async fn store_read(wallet: &PlatformWallet, identity_id: [u8; 32]) -> bool {
    managed(wallet, identity_id, |m| {
        m.dashpay().private_contact_requests_read()
    })
    .await
}

pub(super) async fn tracked(
    wallet: &PlatformWallet,
    identity_id: [u8; 32],
    contacts: &[Identifier],
) -> Vec<(Option<ContactRequest>, Option<ContactRequest>)> {
    managed(wallet, identity_id, |m| {
        contacts
            .iter()
            .map(|c| {
                (
                    m.dashpay().outgoing_request(c).cloned(),
                    m.dashpay().incoming_request(c).cloned(),
                )
            })
            .collect()
    })
    .await
}

pub(super) async fn set_identity_known(wallet: &PlatformWallet, ident: &Identity, known: bool) {
    let mut sdk = (*wallet.identity().sdk).clone();
    let mut mock = sdk.mock();
    mock.remove_fetch_expectation::<Identity, _>(ident.id())
        .await;
    if known {
        mock.expect_fetch(ident.id(), Some(ident.clone()))
            .await
            .expect("identity expectation");
    }
}

pub(super) async fn expect_dashpay_nonce(wallet: &PlatformWallet, sender: &Identity, nonce: u64) {
    let mut sdk = (*wallet.identity().sdk).clone();
    let key = (sender.id(), dashpay_contract().expect("DashPay").id());
    sdk.mock()
        .remove_fetch_expectation::<IdentityContractNonceFetcher, _>(key)
        .await;
    sdk.mock()
        .expect_fetch(key, Some(IdentityContractNonceFetcher(nonce)))
        .await
        .expect("nonce read");
}

pub(super) async fn expect_sent_request(
    wallet: &PlatformWallet,
    sender: &Identity,
    recipient: &Identity,
    account_reference: u32,
    document: Option<Document>,
) {
    let mut sdk = (*wallet.identity().sdk).clone();
    let mut documents = Documents::new();
    if let Some(doc) = document {
        documents.insert(doc.id(), Some(doc));
    }
    sdk.mock()
        .expect_fetch_many::<Identifier, Document, _, Documents>(
            sent_contact_request_query(&sender.id(), &recipient.id(), account_reference)
                .expect("query"),
            Some(documents),
        )
        .await
        .expect("request read");
}

pub(super) fn sent_request_document(
    sender: &Identity,
    recipient: &Identity,
    account_reference: u32,
) -> Document {
    Document::V0(DocumentV0 {
        id: Identifier::from([0x5E; 32]),
        owner_id: sender.id(),
        properties: BTreeMap::from([
            (
                "toUserId".into(),
                Value::Identifier(recipient.id().to_buffer()),
            ),
            ("senderKeyIndex".into(), Value::U32(ENCRYPTION_KEY_ID)),
            ("recipientKeyIndex".into(), Value::U32(DECRYPTION_KEY_ID)),
            ("accountReference".into(), Value::U32(account_reference)),
            ("encryptedPublicKey".into(), Value::Bytes(vec![7; 96])),
        ]),
        created_at: Some(BLOCK_TIME_MS),
        created_at_core_block_height: Some(100),
        ..Default::default()
    })
}

pub(super) async fn unconfirmed_to(
    wallet: &PlatformWallet,
    sender: [u8; 32],
    recipient: &Identity,
) -> Option<(StateTransition, u32)> {
    managed(wallet, sender, |m| {
        m.dashpay()
            .unconfirmed_public_request(&recipient.id())
            .map(|h| (h.transition.clone(), h.account_reference))
    })
    .await
}

pub(super) async fn broadcasts_of(wallet: &PlatformWallet, transition: &StateTransition) -> usize {
    let mut sdk = (*wallet.identity().sdk).clone();
    let req = transition
        .broadcast_request_for_state_transition()
        .expect("encodes");
    let count = sdk.mock().request_count(&req).await;
    count
}

pub(super) fn public_request(
    sender: &Identity,
    recipient: &Identity,
    account_reference: u32,
) -> ContactRequest {
    ContactRequest::new(
        sender.id(),
        recipient.id(),
        ENCRYPTION_KEY_ID,
        DECRYPTION_KEY_ID,
        account_reference,
        vec![7; 96],
        100,
        BLOCK_TIME_MS,
    )
}

pub(super) async fn track_incoming(wallet: &PlatformWallet, request: &ContactRequest) {
    let iw = wallet.identity();
    let mut wm = iw.wallet_manager.write().await;
    wm.get_wallet_info_mut(&wallet.wallet_id())
        .expect("wallet info")
        .identity_manager
        .managed_identity_mut(&request.recipient_id)
        .expect("recipient")
        .add_incoming_contact_request(request.clone(), &iw.persister)
        .expect("incoming request");
}

pub(super) async fn unconfirmed_public_request(
    alice: &Identity,
    bob: &Identity,
    s: &impl dpp::identity::signer::Signer<IdentityPublicKey>,
    crypto: &SeedCryptoProvider,
) -> (
    PlatformWalletManager<PrivateTestPersister>,
    Arc<PlatformWallet>,
    StateTransition,
    u32,
) {
    unconfirmed_public_request_on(PrivateTestPersister::inline(), alice, bob, s, crypto).await
}

pub(super) async fn unconfirmed_public_request_on<P: PlatformWalletPersistence + 'static>(
    persistence: Arc<P>,
    alice: &Identity,
    bob: &Identity,
    s: &impl dpp::identity::signer::Signer<IdentityPublicKey>,
    crypto: &SeedCryptoProvider,
) -> (
    PlatformWalletManager<P>,
    Arc<PlatformWallet>,
    StateTransition,
    u32,
) {
    let (manager, alice_wallet) =
        wallet_on(persistence, ALICE_PHRASE, alice, &[alice, bob], vec![]).await;
    expect_dashpay_nonce(&alice_wallet, alice, 3).await;
    let sent = send_public(&alice_wallet, alice, bob, s, crypto).await;
    assert!(
        matches!(&sent, Err(PlatformWalletError::Sdk(e)) if e.is_state_transition_result_unconfirmed()),
        "{sent:?}"
    );
    let (transition, reference) = unconfirmed_to(&alice_wallet, ALICE, bob)
        .await
        .expect("held");
    (manager, alice_wallet, transition, reference)
}

pub(super) async fn alice_to_bob(shielded_address: [u8; 43]) -> (Vec<u8>, ContactRequest) {
    let alice = Party::alice();
    let bob = Party::bob();
    let (_am, alice_wallet) = wallet(
        ALICE_PHRASE,
        &alice.identity,
        &[&alice.identity, &bob.identity],
        vec![],
    )
    .await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    let given = give_every_contact(shielded_address);
    send_private(
        &alice_wallet,
        &alice.identity,
        &bob.identity,
        None,
        &alice.signer,
        &alice.crypto,
        append_entry(&alice_wallet, 0, vec![], &kept),
    )
    .await
    .expect("Alice sends");
    drop(given);
    let entry = lock_unpoisoned(&kept).remove(0).to_vec();
    let (_bm, bob_wallet) = wallet(
        BOB_PHRASE,
        &bob.identity,
        &[&alice.identity, &bob.identity],
        vec![entry.clone()],
    )
    .await;
    bob_wallet
        .identity()
        .dashpay()
        .sync_private_contact_requests(&bob.crypto, 4)
        .await
        .expect("Bob reads store");
    let received = managed(&bob_wallet, BOB, |m| {
        m.dashpay().incoming_request(&alice.id()).cloned()
    })
    .await
    .expect("Bob holds Alice's request");
    (entry, received)
}

// ---------------------------------------------------------------------------
// Concise DashPayView call wrappers
// ---------------------------------------------------------------------------

pub(super) async fn send_public<S, C>(
    wallet: &PlatformWallet,
    sender: &Identity,
    recipient: &Identity,
    s: &S,
    crypto: &C,
) -> Result<ContactRequest, PlatformWalletError>
where
    S: dpp::identity::signer::Signer<IdentityPublicKey> + Send + Sync,
    C: ContactCryptoProvider + Sync,
{
    wallet
        .identity()
        .dashpay()
        .send_contact_request_with_external_signer(
            &sender.id(),
            &recipient.id(),
            None,
            AutoAcceptProofSource::None,
            s,
            crypto,
        )
        .await
}

pub(super) async fn send_private<S, C, F, Fut>(
    wallet: &PlatformWallet,
    sender: &Identity,
    recipient: &Identity,
    label: Option<String>,
    s: &S,
    crypto: &C,
    pay: F,
) -> Result<ContactRequest, PlatformWalletError>
where
    S: dpp::identity::signer::Signer<IdentityPublicKey> + Send + Sync,
    C: ContactCryptoProvider + Sync,
    F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
    Fut: Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send,
{
    wallet
        .identity()
        .dashpay()
        .send_private_contact_request(
            &sender.id(),
            &recipient.id(),
            label,
            AutoAcceptProofSource::None,
            s,
            crypto,
            pay,
        )
        .await
}

pub(super) async fn accept_in_kind<S, C, F, Fut>(
    wallet: &PlatformWallet,
    request: &ContactRequest,
    s: &S,
    crypto: &C,
    pay: F,
) -> Result<EstablishedContact, PlatformWalletError>
where
    S: dpp::identity::signer::Signer<IdentityPublicKey> + Send + Sync,
    C: ContactCryptoProvider + Sync,
    F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
    Fut: Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send,
{
    wallet
        .identity()
        .dashpay()
        .accept_contact_request_replying_in_kind(request, s, crypto, pay)
        .await
}

// ---------------------------------------------------------------------------
// Shielded-only fixtures
// ---------------------------------------------------------------------------

#[cfg(feature = "shielded")]
pub(super) fn private_contact_request_payment(entry: BinaryData) -> StateTransition {
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;

    let action = SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; 216],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
        dashpay_contract().expect("DashPay").id(),
        PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME.to_string(),
        vec![entry],
        vec![action.clone(), action],
        0,
        [7; 32],
        vec![8; 64],
        [9; 64],
        PlatformVersion::latest(),
    )
    .expect("type 29 transition")
}

#[cfg(feature = "shielded")]
pub(super) fn journal_alice_to_bob(path: &std::path::Path, wallet_id: WalletId) {
    let (alice, bob) = (identity(ALICE_PHRASE, ALICE), identity(BOB_PHRASE, BOB));
    FileBackedShieldedStore::open_path(path, 100)
        .expect("store")
        .journal_private_payments(
            wallet_id,
            &[PrivatePaymentRecord {
                account_index: 0,
                activity_id: [0x71; 32],
                anchor: [0x7C; 32],
                anchor_height: Some(1),
                commitment: [0x72; 32],
                payment: PrivateContactPayment {
                    sender: alice.id().to_buffer(),
                    recipient: bob.id().to_buffer(),
                    account_reference: 1,
                },
                nullifiers: vec![[0x12; 32]],
                entry_hash: None,
                store_position: None,
            }],
        )
        .expect("journaled");
}

#[cfg(feature = "shielded")]
pub(super) async fn alice_bound_at_her_slot() -> (
    PlatformWalletManager<PrivateTestPersister>,
    Arc<PlatformWallet>,
    Identity,
    Identity,
    tempfile::TempDir,
    Arc<NetworkShieldedCoordinator>,
) {
    let mut alice = identity(ALICE_PHRASE, ALICE);
    let master =
        key_wallet::bip32::ExtendedPrivKey::new_master(Network::Testnet, &seed(ALICE_PHRASE))
            .expect("master key");
    let derived = derive_ecdsa_identity_auth_keypair_from_master(
        &master,
        Network::Testnet,
        0,
        MASTER_KEY_INDEX,
    )
    .expect("master key");
    alice.add_public_key(IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 3,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::MASTER,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: BinaryData::new(derived.public_key.to_vec()),
        disabled_at: None,
    }));
    let bob = identity(BOB_PHRASE, BOB);
    let persistence = PrivateTestPersister::attesting(
        PersistenceCapabilities::SHIELDED_FVK_RESTART
            .union(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART),
    );
    let (manager, alice_wallet) =
        wallet_on(persistence, ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
    let dir = tempfile::tempdir().expect("temp dir");
    let db_path = dir.path().join("tree.sqlite");
    let coordinator = Arc::new(NetworkShieldedCoordinator::new(
        Arc::clone(&alice_wallet.identity().sdk),
        Network::Testnet,
        db_path.clone(),
        FileBackedShieldedStore::open_path(&db_path, 100).expect("store"),
    ));
    alice_wallet
        .bind_shielded(&seed(ALICE_PHRASE), &[0], &coordinator)
        .await
        .expect("bound");
    (manager, alice_wallet, alice, bob, dir, coordinator)
}

#[cfg(feature = "shielded")]
pub(super) fn refused_for_rekeyed_address(error: &PlatformWalletError) -> bool {
    matches!(error, PlatformWalletError::InvalidIdentityData(msg)
        if msg.contains("no longer bound to that key"))
}

#[cfg(feature = "shielded")]
pub(super) struct ExpiryFixture {
    pub(super) _manager: PlatformWalletManager<PrivateTestPersister>,
    pub(super) persistence: Arc<PrivateTestPersister>,
    pub(super) wallet: Arc<PlatformWallet>,
    pub(super) coordinator: Arc<NetworkShieldedCoordinator>,
    pub(super) subwallet: SubwalletId,
    pub(super) input: ShieldedNote,
    pub(super) db_path: std::path::PathBuf,
    pub(super) _dir: tempfile::TempDir,
}

#[cfg(feature = "shielded")]
impl ExpiryFixture {
    pub(super) const ANCHOR_SET_HEIGHT: u64 = 10;
    pub(super) const ANCHOR: [u8; 32] = [0x7C; 32];

    pub(super) fn exit(self) -> (tempfile::TempDir, std::path::PathBuf) {
        (self._dir, self.db_path)
    }

    pub(super) async fn new() -> Self {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let persistence = PrivateTestPersister::attesting(
            PersistenceCapabilities::SHIELDED_FVK_RESTART
                .union(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART),
        );
        let (manager, wallet) = wallet_on(
            Arc::clone(&persistence),
            ALICE_PHRASE,
            &alice,
            &[&alice, &bob],
            vec![],
        )
        .await;
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("tree.sqlite");
        let coordinator = Arc::new(NetworkShieldedCoordinator::new(
            Arc::clone(&wallet.identity().sdk),
            Network::Testnet,
            db_path.clone(),
            FileBackedShieldedStore::open_path(&db_path, 100).expect("store"),
        ));
        wallet
            .bind_shielded(&seed(ALICE_PHRASE), &[0], &coordinator)
            .await
            .expect("bound");
        let subwallet = SubwalletId::new(wallet.wallet_id(), 0);
        let input = ShieldedNote {
            position: 0,
            cmx: [0x11; 32],
            nullifier: [0x12; 32],
            block_height: 1,
            is_spent: false,
            value: 1_000_000_000_000,
            note_data: vec![],
        };
        coordinator
            .store()
            .write()
            .await
            .save_note(subwallet, &input)
            .expect("input note");
        Self {
            _manager: manager,
            persistence,
            wallet,
            coordinator,
            subwallet,
            input,
            db_path,
            _dir: dir,
        }
    }

    pub(super) fn prove_at(&self, height: u64) {
        let mut sdk = (*self.wallet.identity().sdk).clone();
        sdk.mock().set_response_height(height);
    }

    pub(super) async fn pay_unconfirmed(&self, anchor: [u8; 32], anchor_height: u64) -> BinaryData {
        let alice = Party::alice();
        let bob = Party::bob();
        let paid = Arc::new(Mutex::new(Vec::new()));
        let pay = {
            let store = Arc::clone(self.coordinator.store());
            let paid = Arc::clone(&paid);
            let subwallet = self.subwallet;
            let nullifier = self.input.nullifier;
            let (sender, recipient) = (alice.id(), bob.id());
            move |entry: BinaryData, started: PaymentStarted| async move {
                lock_unpoisoned(&paid).push(entry.clone());
                let transition = private_contact_request_payment(entry);
                arm_redrive_before_broadcast(
                    &store,
                    subwallet,
                    Some([0x7D; 32]),
                    anchor,
                    vec![nullifier],
                    &transition,
                    "private document create from shielded pool",
                    Some(PrivateContactPayment {
                        sender: sender.to_buffer(),
                        recipient: recipient.to_buffer(),
                        account_reference: started.account_reference().expect("account_reference"),
                    }),
                    Some(&started),
                    anchor_height,
                )
                .await?;
                Err::<ResponseMetadata, _>(PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "private document create from shielded pool",
                    reason: "the result wait timed out".to_string(),
                })
            }
        };
        let sent = send_private(
            &self.wallet,
            &alice.identity,
            &bob.identity,
            None,
            &alice.signer,
            &alice.crypto,
            pay,
        )
        .await;
        assert!(
            matches!(
                sent,
                Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
            ),
            "{sent:?}"
        );
        let entry = lock_unpoisoned(&paid)[0].clone();
        entry
    }

    pub(super) async fn journal_snapshot(&self) -> Vec<(WalletId, PrivatePaymentRecord)> {
        private_payment_journal_snapshot(
            &*self.coordinator.store().read().await,
            [self.wallet.wallet_id()],
        )
    }

    pub(super) async fn journal_commitment(&self) -> [u8; 32] {
        self.journal_snapshot().await[0].1.commitment
    }

    pub(super) async fn discharge(
        &self,
        journal: &[(WalletId, PrivatePaymentRecord)],
        recorded: &HashSet<[u8; 32]>,
        scan_covered_height: Option<u64>,
    ) {
        self.coordinator
            .discharge_expired_private_payments(
                journal,
                PrunedAnchorEvidence {
                    recorded,
                    height: Self::ANCHOR_SET_HEIGHT,
                    scan_covered_height,
                    heightless: None,
                },
            )
            .await;
    }

    pub(super) async fn journaled(&self) -> usize {
        self.coordinator
            .store()
            .read()
            .await
            .private_payment_journal(self.wallet.wallet_id())
            .expect("journal")
            .len()
    }

    pub(super) async fn send_again<F, Fut>(
        &self,
        pay: F,
    ) -> Result<ContactRequest, PlatformWalletError>
    where
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = Result<ResponseMetadata, PlatformWalletError>> + Send,
    {
        let alice = Party::alice();
        let bob = Party::bob();
        send_private(
            &self.wallet,
            &alice.identity,
            &bob.identity,
            None,
            &alice.signer,
            &alice.crypto,
            pay,
        )
        .await
    }

    pub(super) async fn assert_kept(&self, case: &str) {
        assert_eq!(self.journaled().await, 1, "{case}: record stays");
        let held = self.send_again(no_payment).await;
        assert!(
            matches!(
                held,
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "{case}: {held:?}"
        );
    }

    pub(super) async fn assert_discharged(&self, case: &str) {
        assert_eq!(self.journaled().await, 0, "{case}: discharged");
        let retry = Arc::new(Mutex::new(Vec::new()));
        let retried = self.send_again(keep_entry(&retry)).await;
        assert!(
            matches!(
                source_of(&retried),
                Err(PlatformWalletError::PrivateContactRequestPending(_))
            ),
            "{case}: {retried:?}"
        );
        assert_eq!(lock_unpoisoned(&retry).len(), 1, "{case}: retry pays");
        let reopened =
            FileBackedShieldedStore::open_file_view(&self.db_path, 100).expect("reopened");
        assert!(
            reopened
                .private_payment_journal(self.wallet.wallet_id())
                .expect("journal")
                .is_empty(),
            "{case}: reopened store keeps discharge"
        );
    }
}
