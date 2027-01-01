use super::super::{
    contact_info::contact_info_docs_query, contact_request_intent::OlderRequestAskedFor,
    contact_requests::sent_contact_request_query,
    contact_shielded_address::test_hooks::give_every_contact,
};
use super::*;
use crate::changeset::{ClientWalletStartState, IdentityManagerStartState};
use crate::test_support::prelude::*;
use crate::test_support::RecordingPersister;
use dash_sdk::query_types::{Documents, IdentityContractNonceFetcher};
use std::future::Future;

use crate::util::now_secs;
use crate::wallet::identity::crypto::auto_accept::{
    auto_accept_derivation_path, contact_code_key_derivation_path, encode_auto_accept_key_blob,
    encode_dashpay_contact_uri, parse_dashpay_contact_uri,
};
use crate::wallet::identity::crypto::contact_info::{
    decode_private_data, encode_private_data, ContactInfoPrivateData, UnreadableContactInfo,
};
use crate::wallet::identity::network::contact_requests::{
    select_own_encryption_key, PublicPairClaim,
};
#[cfg(feature = "shielded")]
use crate::wallet::identity::network::derive_ecdsa_identity_auth_keypair_from_master;
use crate::wallet::identity::network::key_exchange_signing_key;
use crate::wallet::identity::network::new_identity_keys::append_classical_dashpay_keys;
#[cfg(feature = "shielded")]
use crate::wallet::identity::network::MASTER_KEY_INDEX;
use crate::wallet::identity::network::{
    identity_auth_derivation_path_for_type, ContactInfoPublishOutcome, SeedCryptoProvider,
};
use crate::wallet::identity::network::{new_identity_keys, NewIdentityKey};
use crate::wallet::identity::state::managed_identity::ReadOf;
#[cfg(feature = "shielded")]
use crate::wallet::identity::state::manager::NewIdentityKeyOrigin;
#[cfg(feature = "shielded")]
use crate::wallet::shielded::coordinator::{
    heightless_tree_bounds, private_payment_journal_snapshot, HeightlessAnchorEvidence,
    PrunedAnchorEvidence,
};
#[cfg(feature = "shielded")]
use crate::wallet::shielded::operations::{
    arm_redrive_before_broadcast, pay_private_document_with_outcome, TestBroadcastOutcome,
};
#[cfg(feature = "shielded")]
use crate::wallet::shielded::{
    shielded_identity_account_index, FileBackedShieldedStore, NetworkShieldedCoordinator,
    PaidContactRequest, PrivateContactPayment, PrivatePaymentRecord, ShieldedNote, ShieldedStore,
    SubwalletId,
};
use crate::write_evidence::test_waits::{full_wait, full_wait_in, waited_at};
use crate::write_evidence::{AbsentWait, WaitResult, WriteEvidence, WriteStep, Written};
use crate::EstablishedContact;
use crate::{
    contact_code_kind, contact_code_username, ClassicalDashPayKeySlot, ContactCodeKind,
    ContactRequestIntent, ContactRequestOutcome, ContactRequestRoute, KeyExchangeKeySlot,
    MissingShieldedAddress, ShieldedAddressChoice,
};
use crate::{
    test_support::NoopTestEventHandler as NoopEventHandler,
    wallet::identity::network::contacts::RegisterExternalError,
};
use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::{
    error::ContextProviderError,
    platform::{
        dashpay::ROOT_OUTPUTS_ARE_ACTIVE,
        private_document_entries::{PrivateDocumentEntriesQuery, PrivateDocumentEntry},
        private_document_scan::PrivateDocumentScan,
        ContextProvider,
    },
};
#[cfg(feature = "shielded")]
use dpp::state_transition::batch_transition::{
    accessors::DocumentsBatchTransitionAccessorsV0,
    batched_transition::{document_transition::DocumentTransition, BatchedTransitionRef},
    document_create_transition::v0::v0_methods::DocumentCreateTransitionV0Methods,
};
use dpp::{
    address_funds::AddressWitness,
    dashcore::crypto::ecdsa::EcdsaSecretKey,
    data_contract::{schema::DataContractSchemaMethodsV0, DataContract, TokenConfiguration},
    document::{Document, DocumentV0},
    identity::contract_bounds::ContractBounds,
    identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0,
    platform_value::Value,
    state_transition::{batch_transition::BatchTransition, StateTransition},
    ProtocolError,
};
use key_wallet::Seed;
use key_wallet::{account::account_collection::DashpayAccountKey, bip32::DerivationPath};
use platform_encryption::AutoAcceptKey;
use platform_encryption::{
    account_reference_version, decrypt_account_label, decrypt_extended_public_key,
};
use secp256k1::SecretKey;
#[cfg(feature = "shielded")]
use std::collections::HashSet;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Mutex,
};
#[cfg(feature = "shielded")]
use tokio_util::sync::CancellationToken;

/// Why the wallets of these tests, whose shielded side nobody sets up, send no shielded address.
const NO_ADDRESS: MissingShieldedAddress = if cfg!(feature = "shielded") {
    MissingShieldedAddress::ShieldedNotSetUp
} else {
    MissingShieldedAddress::BuiltWithoutShielded
};

fn source_of<T>(result: &WalletResult<T>) -> Result<&T, &PlatformWalletError> {
    result
        .as_ref()
        .map_err(PlatformWalletError::dispatched_source)
}

fn participants() -> (Identity, Identity) {
    (identity(ALICE_PHRASE, ALICE), identity(BOB_PHRASE, BOB))
}

fn signing_pair() -> (
    Identity,
    Identity,
    SeedCryptoProvider,
    simple_signer::signer::SimpleSigner,
) {
    let (alice, bob) = participants();
    let crypto = crypto_for(ALICE_PHRASE);
    let signer = signer(ALICE_PHRASE, &alice);
    (alice, bob, crypto, signer)
}

fn crypto_for(phrase: &str) -> SeedCryptoProvider {
    SeedCryptoProvider::from_seed(seed(phrase), Network::Testnet)
}

impl DashPayView<'_> {
    async fn scan_four(
        &self,
        crypto: &(impl ContactCryptoProvider + Sync),
    ) -> PrivateContactSyncReport {
        self.sync_private_contact_requests(crypto, 4).await.unwrap()
    }

    async fn send_public(
        &self,
        from: &Identity,
        to: &Identity,
        signer: &impl Signer<IdentityPublicKey>,
        crypto: &(impl ContactCryptoProvider + Sync),
    ) -> WalletResult<ContactRequest> {
        self.send_contact_request_with_external_signer(
            &from.id(),
            &to.id(),
            ContactRequestIntent::Again,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            signer,
            crypto,
        )
        .await
        .map(|sent| sent.value.into_request())
    }

    async fn send_private<F, Fut>(
        &self,
        from: &Identity,
        to: &Identity,
        signer: &impl Signer<IdentityPublicKey>,
        crypto: &(impl ContactCryptoProvider + Sync),
        pay: F,
    ) -> WalletResult<ContactRequest>
    where
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = WalletResult<WaitResult>> + Send,
    {
        self.send_private_contact_request(
            &from.id(),
            &to.id(),
            ContactRequestIntent::Again,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            signer,
            crypto,
            pay,
        )
        .await
        .map(|sent| sent.value.into_request())
    }
}

const ALICE_PHRASE: &str = "abandon abandon abandon abandon abandon abandon abandon abandon \
                            abandon abandon abandon about";
const BOB_PHRASE: &str =
    "legal winner thank year wave sausage worth useful legal winner thank yellow";
const ALICE: [u8; 32] = [0xA1; 32];
const BOB: [u8; 32] = [0xB1; 32];
const CAROL_PHRASE: &str =
    "letter advice cage absurd amount doctor acoustic avoid letter advice cage above";
const CAROL: [u8; 32] = [0xC2; 32];
const BLOCK_TIME_MS: u64 = 1_700_000_000_000;
const SIGNING_KEY_ID: KeyID = 0;
const ENCRYPTION_KEY_ID: KeyID = 1;
const DECRYPTION_KEY_ID: KeyID = 2;

#[derive(Default)]
/// A backend that keeps nothing, declaring that it keeps the private contact request scan state,
/// so private payments, which need their recovery marker kept, run over it. The tests using it
/// never reload what it kept.
struct NoPersistence;

impl PlatformWalletPersistence for NoPersistence {
    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART
    }

    noop_persistence!(store, load);
}

/// A context provider holding the bundled DashPay contract.
struct DashpayContractProvider(Arc<DataContract>);

impl ContextProvider for DashpayContractProvider {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok((*id == self.0.id()).then(|| Arc::clone(&self.0)))
    }

    fn get_token_configuration(
        &self,
        _token_id: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        Ok(None)
    }

    fn get_quorum_public_key(
        &self,
        _quorum_type: u32,
        _quorum_hash: [u8; 32],
        _core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        Err(ContextProviderError::Config(
            "no quorum keys in this test".into(),
        ))
    }

    fn get_platform_activation_height(&self) -> Result<u32, ContextProviderError> {
        Ok(1)
    }
}

fn seed(phrase: &str) -> [u8; 64] {
    *Mnemonic::from_phrase(phrase).unwrap().to_seed("")
}

fn identity_secret_key(phrase: &str, key_id: KeyID) -> SecretKey {
    let wallet = key_wallet::wallet::Wallet::from_seed(
        Seed::new(seed(phrase)),
        Network::Testnet,
        WalletAccountCreationOptions::None,
    )
    .unwrap();
    let path = identity_auth_derivation_path_for_type(
        Network::Testnet,
        KeyDerivationType::ECDSA,
        0,
        key_id,
    )
    .unwrap();
    let xprv = wallet.derive_extended_private_key(&path).unwrap();
    SecretKey::from_secret_bytes(*xprv.private_key.to_bytes()).unwrap()
}

fn identity(phrase: &str, id: [u8; 32]) -> Identity {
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
    fixtures::identity(
        Identifier::from(id),
        keys.into_iter().map(|key| (key.id(), key)).collect(),
    )
}

fn signer(phrase: &str, identity: &Identity) -> simple_signer::signer::SimpleSigner {
    let mut signer = simple_signer::signer::SimpleSigner::default();
    signer.add_identity_public_key(
        identity
            .get_public_key_by_id(SIGNING_KEY_ID)
            .unwrap()
            .clone(),
        identity_secret_key(phrase, SIGNING_KEY_ID).to_secret_bytes(),
    );
    signer
}

/// A backend recording every changeset stored, attesting `capabilities`.
#[derive(Default)]
struct RecordingPersistence {
    capabilities: PersistenceCapabilities,
    stored: Mutex<Vec<PlatformWalletChangeSet>>,
    positions_fail: AtomicBool,
    refusing: Mutex<Option<PersistenceErrorKind>>,
    accounts_fail: AtomicBool,
}

impl RecordingPersistence {
    fn for_scan() -> Arc<Self> {
        Self::attesting(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART)
    }
    fn attesting(capabilities: PersistenceCapabilities) -> Arc<Self> {
        Arc::new(Self {
            capabilities,
            stored: Mutex::new(Vec::new()),
            positions_fail: AtomicBool::new(false),
            refusing: Mutex::new(None),
            accounts_fail: AtomicBool::new(false),
        })
    }

    fn refuse_stores(&self, refusal: Option<PersistenceErrorKind>) {
        *self.refusing.lock().unwrap() = refusal;
    }

    fn contacts(&self) -> Vec<ContactChangeSet> {
        self.stored
            .lock()
            .unwrap()
            .iter()
            .filter_map(|changeset| changeset.contacts.clone())
            .collect()
    }
}

impl PlatformWalletPersistence for RecordingPersistence {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if let Some(kind) = *self.refusing.lock().unwrap() {
            return Err(PersistenceError::backend_with_kind(kind, "refused"));
        }
        if self.positions_fail.load(Ordering::SeqCst)
            && changeset
                .contacts
                .as_ref()
                .is_some_and(|contacts| !contacts.private_contact_requests_positions.is_empty())
        {
            return Err(PersistenceError::backend("the disk is full"));
        }
        if self.accounts_fail.load(Ordering::SeqCst) && !changeset.account_registrations.is_empty()
        {
            return Err(PersistenceError::backend("the disk is full"));
        }
        self.stored.lock().unwrap().push(changeset);
        Ok(())
    }

    noop_persistence!(load);

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.capabilities
    }
}

async fn bob_with(
    alice: &Identity,
    bob: &Identity,
    entries: Vec<Vec<u8>>,
) -> (PlatformWalletManager<NoPersistence>, Arc<PlatformWallet>) {
    wallet(BOB_PHRASE, bob, &[alice, bob], entries).await
}

async fn alice_with(
    alice: &Identity,
    bob: &Identity,
) -> (PlatformWalletManager<NoPersistence>, Arc<PlatformWallet>) {
    wallet(ALICE_PHRASE, alice, &[alice, bob], vec![]).await
}

async fn wallet(
    phrase: &str,
    own: &Identity,
    known: &[&Identity],
    entries: Vec<Vec<u8>>,
) -> (PlatformWalletManager<NoPersistence>, Arc<PlatformWallet>) {
    wallet_on(Arc::new(NoPersistence), phrase, own, known, entries).await
}

/// [`wallet_at`] at protocol version 15, the last at which a new identity registers the
/// secp256k1 DashPay keys a `contactRequest` and a `privateContactRequest` are encrypted with
/// and to.
async fn wallet_on<P: PlatformWalletPersistence + 'static>(
    persistence: Arc<P>,
    phrase: &str,
    own: &Identity,
    known: &[&Identity],
    entries: Vec<Vec<u8>>,
) -> (PlatformWalletManager<P>, Arc<PlatformWallet>) {
    wallet_at(persistence, phrase, own, known, entries, classical(), None).await
}

async fn wallet_at<P: PlatformWalletPersistence + 'static>(
    persistence: Arc<P>,
    phrase: &str,
    own: &Identity,
    known: &[&Identity],
    entries: Vec<Vec<u8>>,
    platform_version: &'static PlatformVersion,
    verified_network: Option<u32>,
) -> (PlatformWalletManager<P>, Arc<PlatformWallet>) {
    let sdk = dashpay_sdk(known, entries, platform_version, verified_network).await;
    wallet_with_sdk(sdk, persistence, phrase, own).await
}

async fn wallet_with_sdk<P: PlatformWalletPersistence + 'static>(
    sdk: dash_sdk::Sdk,
    persistence: Arc<P>,
    phrase: &str,
    own: &Identity,
) -> (PlatformWalletManager<P>, Arc<PlatformWallet>) {
    let manager =
        PlatformWalletManager::new(Arc::new(sdk), persistence, Arc::new(NoopEventHandler));
    let wallet = manager.seeded_wallet(Network::Testnet, &seed(phrase)).await;
    {
        let iw = wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet.wallet_id());
        info.identity_manager
            .add_identity(own.clone(), 0, wallet.wallet_id(), &iw.persister)
            .unwrap();
    }
    #[cfg(feature = "shielded")]
    wallet.persister().private_payments_restored();
    (manager, wallet)
}

async fn dashpay_sdk(
    known: &[&Identity],
    entries: Vec<Vec<u8>>,
    platform_version: &'static PlatformVersion,
    verified_network: Option<u32>,
) -> dash_sdk::Sdk {
    let contract = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::Dashpay,
        platform_version,
    )
    .unwrap();
    dashpay_sdk_serving(contract, known, entries, platform_version, verified_network).await
}

/// [`dashpay_sdk`] on a network whose DashPay is `contract`.
async fn dashpay_sdk_serving(
    contract: DataContract,
    known: &[&Identity],
    entries: Vec<Vec<u8>>,
    platform_version: &'static PlatformVersion,
    verified_network: Option<u32>,
) -> dash_sdk::Sdk {
    let contract = Arc::new(contract);
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(platform_version)
        .with_context_provider(DashpayContractProvider(Arc::clone(&contract)))
        .build()
        .unwrap();
    if let Some(verified) = verified_network {
        sdk.mock_verified_protocol_version(verified).unwrap();
    }
    sdk.mock()
        .expect_fetch(contract.id(), Some((*contract).clone()))
        .await
        .unwrap();
    for identity in known {
        sdk.mock()
            .expect_fetch(identity.id(), Some((*identity).clone()))
            .await
            .unwrap();
    }
    for identity in known {
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                sent_requests_query_on(Arc::clone(&contract), identity),
                Some(Documents::new()),
            )
            .await
            .unwrap();
    }
    expect_store_from(&mut sdk, 0, entries).await;
    sdk
}

/// A backend handing back, on every load, a wallet as [`snapshot`] or [`scan_state_snapshot`] took
/// it: the relaunch of a wallet from an earlier process, with the viewing key its shielded account
/// 0 bound with, when it bound one. It keeps what the relaunched wallet stores.
struct SnapshotPersistence {
    wallet: key_wallet::Wallet,
    core: key_wallet::wallet::ManagedWalletInfo,
    identities: BTreeMap<u32, ManagedIdentity>,
    capabilities: PersistenceCapabilities,
    #[cfg(feature = "shielded")]
    viewing_key: Option<[u8; 96]>,
    stored: Mutex<Vec<PlatformWalletChangeSet>>,
    retained: BTreeMap<WalletId, BTreeMap<Identifier, PrivateContactRequestsPosition>>,
}

impl SnapshotPersistence {
    #[cfg(feature = "shielded")]
    fn last_marker(&self, owner: &Identifier) -> Option<bool> {
        last_marker(&self.stored.lock().unwrap(), owner)
    }
}

fn last_marker(stored: &[PlatformWalletChangeSet], owner: &Identifier) -> Option<bool> {
    stored
        .iter()
        .rev()
        .filter_map(|changeset| changeset.contacts.as_ref())
        .find_map(|contacts| contacts.private_contact_requests_positions.get(owner))
        .map(|position| position.private_payments_unresolved)
}

impl PlatformWalletPersistence for SnapshotPersistence {
    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.capabilities
    }

    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.stored.lock().unwrap().push(changeset);
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let wallet_id = self.wallet.compute_wallet_id();
        let mut wallet_identities = BTreeMap::new();
        wallet_identities.insert(wallet_id, self.identities.clone());
        let mut wallets = BTreeMap::new();
        wallets.insert(
            wallet_id,
            ClientWalletStartState {
                wallet: self.wallet.clone(),
                wallet_info: self.core.clone(),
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
            retained_private_contact_scan_states: self.retained.clone(),
            ..Default::default()
        };
        #[cfg(feature = "shielded")]
        if let Some(viewing_key) = self.viewing_key {
            state
                .shielded
                .viewing_keys
                .insert(SubwalletId::new(wallet_id, 0), viewing_key.to_vec());
        }
        Ok(state)
    }
}

#[cfg(feature = "shielded")]
async fn snapshot(
    wallet: &PlatformWallet,
    owner: &Identifier,
    phrase: &str,
) -> SnapshotPersistence {
    let iw = wallet.identity();
    let wm = iw.core.wallet_manager.read().await;
    let wallet_id = wallet.wallet_id();
    let info = wm.info(&wallet_id);
    let mut identities = BTreeMap::new();
    identities.insert(0, info.managed(owner).clone());
    SnapshotPersistence {
        wallet: wm.get_wallet(&wallet_id).unwrap().clone(),
        core: info.core_wallet.clone(),
        identities,
        capabilities: PersistenceCapabilities::SHIELDED_FVK_RESTART,
        viewing_key: Some(
            fixtures::orchard_keys(&seed(phrase), 0)
                .viewing_keys()
                .to_fvk_bytes(),
        ),
        stored: Mutex::default(),
        retained: BTreeMap::new(),
    }
}

async fn scan_state_snapshot(
    wallet: &PlatformWallet,
    owner: &Identifier,
    unresolved: bool,
) -> SnapshotPersistence {
    let iw = wallet.identity();
    let wm = iw.core.wallet_manager.read().await;
    let wallet_id = wallet.wallet_id();
    let info = wm.info(&wallet_id);
    let mut managed = info.managed(owner).clone();
    managed.apply_private_contact_requests_position(PrivateContactRequestsPosition {
        private_payments_unresolved: unresolved,
        ..managed.private_contact_requests_position_record()
    });
    SnapshotPersistence {
        wallet: wm.get_wallet(&wallet_id).unwrap().clone(),
        core: info.core_wallet.clone(),
        identities: BTreeMap::from([(0, managed)]),
        capabilities: PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        #[cfg(feature = "shielded")]
        viewing_key: None,
        stored: Mutex::default(),
        retained: BTreeMap::new(),
    }
}

#[tokio::test]
async fn should_hold_an_identity_reloaded_marking_an_unresolved_private_payment() {
    for journal_open_before in [false, true] {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = crypto_for(ALICE_PHRASE);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let incoming = public_request(&bob, &alice, 3);
        let (_before_manager, before) = alice_with(&alice, &bob).await;
        add_incoming(&before, ALICE, &incoming).await;
        let kept = Arc::new(scan_state_snapshot(&before, &alice.id(), true).await);

        let manager = PlatformWalletManager::new(
            Arc::new(dashpay_sdk(&[&alice, &bob], vec![], classical(), None).await),
            Arc::clone(&kept),
            Arc::new(NoopEventHandler),
        );
        manager.load_from_persistor().await.unwrap();
        let restarted = manager.registered_wallet(&before.wallet_id()).await;
        assert!(restarted.private_payments_held().await);

        let public = restarted
            .test_dashpay()
            .send_public(&alice, &bob, &alice_signer, &alice_crypto)
            .await;
        assert_matches!(
            public,
            Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
        );
        let accepted = restarted
            .test_dashpay()
            .accept_contact_request_replying_in_kind(
                &incoming,
                ShieldedAddressChoice::Give,
                &alice_signer,
                &alice_crypto,
                no_payment,
            )
            .await;
        assert_matches!(
            accepted,
            Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
        );

        let private = restarted
            .test_dashpay()
            .send_private(&alice, &bob, &alice_signer, &alice_crypto, no_payment)
            .await;
        assert_matches!(
            private,
            Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
        );
        let view = restarted.test_dashpay();
        view.scan_four(&alice_crypto).await;
        assert_eq!(
            view.private_contact_readiness(&alice.id()).await.unwrap(),
            PrivateContactReadiness {
                private_payments_restored: false,
                private_store_read: true,
                unresolved_private_payment: true,
                private_payments_restore_failure: None,
            }
        );
        assert!(restarted.private_payments_held().await);

        #[cfg(feature = "shielded")]
        {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("tree.sqlite");
            if journal_open_before {
                let mut store = fixtures::open_store(&path);
                store
                    .open_private_payment_journal(before.wallet_id())
                    .unwrap();
            }
            manager.configure_shielded(path).await.unwrap();
            if journal_open_before {
                assert!(!restarted.private_payments_held().await);
                assert_eq!(kept.last_marker(&alice.id()), Some(false));
                assert_eq!(
                    view.private_contact_readiness(&alice.id()).await.unwrap(),
                    PrivateContactReadiness {
                        private_payments_restored: true,
                        private_store_read: true,
                        unresolved_private_payment: false,
                        private_payments_restore_failure: None,
                    }
                );
            } else {
                assert!(restarted.private_payments_held().await);
                assert_ne!(kept.last_marker(&alice.id()), Some(false));
                let public = restarted
                    .test_dashpay()
                    .send_public(&alice, &bob, &alice_signer, &alice_crypto)
                    .await;
                assert_matches!(
                    public,
                    Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
                );
            }
        }
        #[cfg(not(feature = "shielded"))]
        assert!(
            restarted.private_payments_held().await,
            "no shielded store restores it here, journal open before: {journal_open_before}"
        );
    }
}

#[tokio::test]
async fn should_store_a_marker_that_differs_from_the_one_last_stored() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let persistence = RecordingPersistence::for_scan();
    let (_manager, alice_wallet) = wallet_on(
        Arc::clone(&persistence),
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        vec![],
    )
    .await;
    let records = || {
        persistence
            .stored
            .lock()
            .unwrap()
            .iter()
            .filter_map(|changeset| changeset.contacts.as_ref())
            .filter(|contacts| {
                contacts
                    .private_contact_requests_positions
                    .contains_key(&alice.id())
            })
            .count()
    };
    let view = alice_wallet.test_dashpay();
    let before = records();
    persistence.positions_fail.store(true, Ordering::SeqCst);
    view.scan_four(&alice_crypto).await;
    assert_eq!(records(), before);
    persistence.positions_fail.store(false, Ordering::SeqCst);

    view.scan_four(&alice_crypto).await;
    assert_eq!(records(), before + 1);
    assert_eq!(
        last_marker(&persistence.stored.lock().unwrap(), &alice.id()),
        Some(false)
    );
    view.scan_four(&alice_crypto).await;
    assert_eq!(records(), before + 1);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_keep_a_journal_record_until_the_request_read_back_is_stored() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    for refusal in [PersistenceErrorKind::Transient, PersistenceErrorKind::Fatal] {
        let fixture = ExpiryFixture::new().await;
        let entry = fixture.pay_at_anchor().await;
        fixture.restore().await;
        let persister = fixture.wallet.persister();
        assert!(persister.private_pair_journaled(&alice.id(), &bob.id()));

        publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
        publish(&fixture.wallet, 1, vec![]).await;
        fixture.persistence.refuse_stores(Some(refusal));
        let view = fixture.wallet.test_dashpay();
        view.scan_four(&alice_crypto).await;
        assert!(!persister.has_read_back_private_entries());
        fixture
            .coordinator
            .discharge_read_back_private_payments()
            .await;
        assert_eq!(fixture.journaled().await, 1);
        assert!(persister.private_pair_journaled(&alice.id(), &bob.id()));
        let retry = Arc::new(Mutex::new(Vec::new()));
        let held = fixture.send_again(keep_entry(&retry)).await;
        assert_matches!(
            held,
            Err(PlatformWalletError::PrivateContactStoreNotRead(_))
        );
        assert!(retry.lock().unwrap().is_empty());

        fixture.persistence.refuse_stores(None);
        view.scan_four(&alice_crypto).await;
        assert!(persister.has_read_back_private_entries());
        fixture
            .coordinator
            .discharge_read_back_private_payments()
            .await;
        assert_eq!(fixture.journaled().await, 0);
        assert!(!persister.private_pair_journaled(&alice.id(), &bob.id()));
        let paid = fixture.send_again(keep_entry(&retry)).await;
        assert_matches!(
            source_of(&paid),
            Err(PlatformWalletError::PrivateContactRequestPending(_))
        );
        assert_eq!(retry.lock().unwrap().len(), 1);
    }
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_hold_a_record_whose_request_was_not_stored_until_a_restart_reads_it_again() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let fixture = ExpiryFixture::new().await;
    let wallet_id = fixture.wallet.wallet_id();
    let mut disk = scan_state_snapshot(&fixture.wallet, &alice.id(), false).await;
    if let Some(managed) = disk.identities.get_mut(&0) {
        let record = managed.private_contact_requests_position_record();
        managed.apply_private_contact_requests_position(PrivateContactRequestsPosition {
            position: 1,
            ..record
        });
    }
    let entry = fixture.pay_at_anchor().await;
    fixture.restore().await;
    publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
    let view = fixture.wallet.test_dashpay();
    fixture
        .persistence
        .refuse_stores(Some(PersistenceErrorKind::Fatal));
    view.scan_four(&alice_crypto).await;
    fixture.persistence.refuse_stores(None);
    assert_eq!(fixture.journaled().await, 1);

    let (_dir, db_path) = fixture.exit();
    let manager = PlatformWalletManager::new(
        Arc::new(
            dashpay_sdk(
                &[&alice, &bob],
                vec![entry.to_vec()],
                PlatformVersion::latest(),
                None,
            )
            .await,
        ),
        Arc::new(disk),
        Arc::new(NoopEventHandler),
    );
    manager.load_from_persistor().await.unwrap();
    manager.configure_shielded(&db_path).await.unwrap();
    let restarted = manager.registered_wallet(&wallet_id).await;
    managed(&restarted, ALICE, |managed| {
        assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
    })
    .await;
    let restarted_view = restarted.test_dashpay();
    assert!(restarted_view
        .private_pair_held(&alice.id(), &bob.id())
        .await
        .unwrap());
    restarted_view.scan_four(&alice_crypto).await;
    managed(&restarted, ALICE, |managed| {
        assert!(managed.dashpay().outgoing_request(&bob.id()).is_some());
    })
    .await;
    let coordinator = manager.shielded_coordinator().await.unwrap();
    restarted
        .restore_private_contact_payments(&coordinator)
        .await
        .unwrap();
    assert!(coordinator
        .store()
        .read()
        .await
        .private_payment_journal(wallet_id)
        .unwrap()
        .is_empty());
    assert!(!restarted_view
        .private_pair_held(&alice.id(), &bob.id())
        .await
        .unwrap());
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_not_take_an_entry_starting_with_a_commitment_as_its_payment() {
    let fixture = ExpiryFixture::new().await;
    let height = ExpiryFixture::ANCHOR_SET_HEIGHT;
    fixture.prove_at(height);
    let entry = fixture.pay_unconfirmed(ExpiryFixture::ANCHOR, height).await;
    let mut forged = entry.to_vec()[..32].to_vec();
    forged.extend_from_slice(&[0xEE; 64]);
    publish(&fixture.wallet, 0, vec![forged]).await;
    let journal = fixture.journal_snapshot().await;
    assert!(journal[0].1.entry_hash.is_some());
    fixture
        .discharge(&journal, &HashSet::new(), Some(height))
        .await;
    fixture.assert_discharged("forged entry").await;
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_read_the_store_for_an_expiry_from_the_position_the_record_kept() {
    let (alice, bob) = participants();
    let fixture = ExpiryFixture::new().await;
    let height = ExpiryFixture::ANCHOR_SET_HEIGHT;
    fixture.prove_at(height);
    let wallet_id = fixture.wallet.wallet_id();
    let record = PrivatePaymentRecord {
        account_index: 0,
        activity_id: [0x71; 32],
        anchor: ExpiryFixture::ANCHOR,
        anchor_height: Some(height),
        commitment: [0x72; 32],
        payment: PrivateContactPayment {
            sender: alice.id().to_buffer(),
            recipient: bob.id().to_buffer(),
            account_reference: 1,
        },
        nullifiers: vec![fixture.input.nullifier],
        entry_hash: Some([0x73; 32]),
        store_position: Some(2),
    };
    fixture
        .coordinator
        .store()
        .write()
        .await
        .journal_private_payments(wallet_id, std::slice::from_ref(&record))
        .unwrap();
    let contract = dashpay_contract().unwrap();
    {
        let mut sdk = (*fixture.wallet.identity().core.sdk).clone();
        sdk.mock()
            .remove_fetch_expectation::<PrivateDocumentEntries, _>(
                PrivateDocumentEntriesQuery::new(
                    contract.id(),
                    PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                    0,
                ),
            )
            .await;
    }
    publish(&fixture.wallet, 2, vec![]).await;
    let journal = fixture.journal_snapshot().await;
    fixture
        .discharge(&journal, &HashSet::new(), Some(height))
        .await;
    assert_eq!(fixture.journaled().await, 0);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_report_a_journaled_payment_unresolved_until_its_record_is_discharged() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let fixture = ExpiryFixture::new().await;
    let entry = fixture.pay_at_anchor().await;
    fixture.restore().await;
    publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
    let view = fixture.wallet.test_dashpay();
    view.scan_four(&alice_crypto).await;
    let readiness = view.private_contact_readiness(&alice.id()).await.unwrap();
    assert!(readiness.unresolved_private_payment);
    assert!(view
        .private_pair_held(&alice.id(), &bob.id())
        .await
        .unwrap());
    fixture
        .coordinator
        .discharge_read_back_private_payments()
        .await;
    let readiness = view.private_contact_readiness(&alice.id()).await.unwrap();
    assert!(!readiness.unresolved_private_payment);
    assert!(!view
        .private_pair_held(&alice.id(), &bob.id())
        .await
        .unwrap());
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_discharge_a_settled_record_only_once_nothing_of_its_wallet_is_owed() {
    use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;

    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let owe_a_change = |fixture: &ExpiryFixture| {
        fixture
            .persistence
            .refuse_stores(Some(PersistenceErrorKind::Transient));
        fixture.wallet.queue_persist(PlatformWalletChangeSet {
            contacts: Some(ContactChangeSet {
                ignored: [(alice.id(), identifier(0xCC))].into(),
                ..ContactChangeSet::default()
            }),
            ..PlatformWalletChangeSet::default()
        });
    };

    let fixture = ExpiryFixture::new().await;
    fixture.pay_at_anchor().await;
    fixture.restore().await;
    let journal = fixture.journal_snapshot().await;
    let reference = journal[0].1.payment.account_reference;
    assert_eq!(platform_encryption::account_reference_version(reference), 0);
    {
        let iw = fixture.wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.get_wallet_info_mut(&fixture.wallet.wallet_id())
            .unwrap()
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap()
            .add_sent_contact_request(
                public_request(
                    &alice,
                    &bob,
                    reference + (1 << ACCOUNT_REFERENCE_VERSION_SHIFT),
                ),
                &iw.persister,
            )
            .unwrap();
    }
    owe_a_change(&fixture);
    fixture.restore().await;
    assert_eq!(fixture.journaled().await, 1);
    fixture.persistence.refuse_stores(None);
    fixture.restore().await;
    assert_eq!(fixture.journaled().await, 0);

    let fixture = ExpiryFixture::new().await;
    let entry = fixture.pay_at_anchor().await;
    fixture.restore().await;
    publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
    fixture.wallet.test_dashpay().scan_four(&alice_crypto).await;
    owe_a_change(&fixture);
    fixture
        .coordinator
        .discharge_read_back_private_payments()
        .await;
    assert_eq!(fixture.journaled().await, 1);
    fixture.persistence.refuse_stores(None);
    fixture
        .coordinator
        .discharge_read_back_private_payments()
        .await;
    assert_eq!(fixture.journaled().await, 0);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_discharge_a_journal_record_a_restoration_finds_settled() {
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let fixture = ExpiryFixture::new().await;
    let entry = fixture.pay_at_anchor().await;
    publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
    fixture.wallet.test_dashpay().scan_four(&alice_crypto).await;
    let _ = fixture.wallet.persister().take_read_back_private_entries();
    assert_eq!(fixture.journaled().await, 1);
    fixture.restore().await;
    assert_eq!(fixture.journaled().await, 0);
}

#[tokio::test]
async fn should_hold_the_signed_public_request_when_cancelled_during_delivery() {
    let (alice, bob) = participants();
    let (_manager, wallet) = alice_with(&alice, &bob).await;
    let view = wallet.test_dashpay();
    let mut claim = view
        .claim_public_pair(&alice.id(), &bob.id(), &OlderRequestAskedFor::First, false)
        .await
        .unwrap()
        .claimed();
    let xpub = crypto_for(ALICE_PHRASE)
        .receiving_xpub(&"m/9'/1'/15'/0'".parse::<DerivationPath>().unwrap())
        .await
        .unwrap();
    let signed = StateTransition::Batch(BatchTransition::V0(Default::default()));
    claim.dispatching(&signed, 71, 0, xpub);
    drop(claim);
    assert_eq!(
        unconfirmed_to(&wallet, ALICE, &bob).await,
        Some((signed, 71))
    );
    assert!(view
        .claim_public_pair(&alice.id(), &bob.id(), &OlderRequestAskedFor::First, false)
        .await
        .is_err());
}

#[tokio::test]
async fn should_refuse_claiming_a_public_pair_once_the_read_before_it_is_rewound() {
    let (alice, bob) = participants();
    let (_manager, wallet) = alice_with(&alice, &bob).await;
    let view = wallet.test_dashpay();
    let refused = view
        .claim_public_pair(&alice.id(), &bob.id(), &OlderRequestAskedFor::First, true)
        .await;
    assert!(
        matches!(
            refused,
            Err(PlatformWalletError::PrivateContactStoreNotRead(sender))
                if sender == alice.id()),
        "{:?}",
        refused.err()
    );
    {
        let iw = wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap()
            .note_private_contact_requests_read_for_tests();
    }
    let claimed = view
        .claim_public_pair(&alice.id(), &bob.id(), &OlderRequestAskedFor::First, true)
        .await;
    assert!(
        matches!(claimed, Ok(PublicPairClaim::Claimed(_))),
        "{:?}",
        claimed.err()
    );
}

#[tokio::test]
async fn should_read_past_a_full_page_from_a_node_behind_before_a_public_request() {
    const H: u64 = 20;
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let (_manager, bob_wallet) = bob_with(&alice, &bob, vec![]).await;
    serve_pages(
        &bob_wallet,
        H,
        vec![
            (0, vec![vec![0xA0; 589], vec![0xA1; 589]], 5, H),
            (2, vec![vec![0xA2; 589], vec![0xA3; 589]], 4, H - 1),
            (4, vec![entry], 5, H),
        ],
    )
    .await;
    let public = bob_wallet
        .test_dashpay()
        .send_public(&bob, &alice, &bob_signer, &bob_crypto)
        .await;
    assert_matches!(
            public,
            Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                if sender == alice.id());
    managed(&bob_wallet, BOB, |managed| {
        assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
    })
    .await;
}

#[tokio::test]
async fn should_not_end_a_rewound_read_at_an_older_walk_target_before_a_public_request() {
    const H: u64 = 20;
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let stale = without_key(&bob, DECRYPTION_KEY_ID);
    let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &bob], vec![]).await;
    let filler = |byte: u8| vec![vec![byte; 589], vec![byte + 1; 589]];
    serve_pages(
        &bob_wallet,
        H,
        vec![
            (0, filler(0xA0), 7, H),
            (2, filler(0xA2), 7, H),
            (4, filler(0xA4), 7, H),
            (6, vec![entry.clone()], 7, H),
            (7, vec![], 7, H),
        ],
    )
    .await;
    let view = bob_wallet.test_dashpay();
    view.sync_private_contact_requests(&bob_crypto, 16)
        .await
        .unwrap();
    assert!(store_read(&bob_wallet, BOB).await);

    set_identity_known(&bob_wallet, &bob, true).await;
    serve_pages(
        &bob_wallet,
        H,
        vec![
            (0, filler(0xA0), 6, H - 1),
            (2, filler(0xA2), 7, H),
            (4, filler(0xA4), 6, H - 1),
            (6, vec![entry], 7, H),
        ],
    )
    .await;
    let public = view
        .send_public(&bob, &alice, &bob_signer, &bob_crypto)
        .await;
    assert_matches!(
            public,
            Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                if sender == alice.id());
    managed(&bob_wallet, BOB, |managed| {
        assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
    })
    .await;
}

#[tokio::test]
async fn should_carry_the_largest_proved_store_size_across_bounded_passes() {
    const H: u64 = 20;
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let (_manager, bob_wallet) = bob_with(&alice, &bob, vec![]).await;
    serve_pages(
        &bob_wallet,
        H,
        vec![
            (0, vec![vec![0xA0; 589], vec![0xA1; 589]], 5, H),
            (2, vec![vec![0xA2; 589], vec![0xA3; 589]], 4, H - 1),
            (4, vec![entry], 5, H),
        ],
    )
    .await;
    let view = bob_wallet.test_dashpay();
    let first = view
        .sync_private_contact_requests(&bob_crypto, 1)
        .await
        .unwrap();
    assert_eq!(first.next_position, 2);
    let second = view
        .sync_private_contact_requests(&bob_crypto, 16)
        .await
        .unwrap();
    assert_eq!(second.next_position, 4);
    assert!(!second.complete);
    assert!(!store_read(&bob_wallet, BOB).await);
    view.sync_private_contact_requests(&bob_crypto, 16)
        .await
        .unwrap();
    assert!(store_read(&bob_wallet, BOB).await);
    managed(&bob_wallet, BOB, |managed| {
        assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
    })
    .await;
}

#[tokio::test]
async fn should_not_end_a_public_request_s_read_below_a_size_an_earlier_call_proved() {
    const H: u64 = 20;
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let (_manager, bob_wallet) = bob_with(&alice, &bob, vec![]).await;
    serve_pages(
        &bob_wallet,
        H,
        vec![
            (0, vec![vec![0xA0; 589], vec![0xA1; 589]], 5, H),
            (2, vec![vec![0xA2; 589], vec![0xA3; 589]], 4, H - 1),
            (4, vec![entry], 5, H),
        ],
    )
    .await;
    let view = bob_wallet.test_dashpay();
    view.sync_private_contact_requests(&bob_crypto, 1)
        .await
        .unwrap();
    let public = view
        .send_public(&bob, &alice, &bob_signer, &bob_crypto)
        .await;
    assert_matches!(
            public,
            Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                if sender == alice.id());
}

async fn serve_pages(
    wallet: &PlatformWallet,
    base: u64,
    pages: Vec<(u64, Vec<Vec<u8>>, u64, u64)>,
) {
    let contract = dashpay_contract().unwrap();
    let mut sdk = (*wallet.identity().core.sdk).clone();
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
        mock.expect_fetch(query.clone(), Some(page)).await.unwrap();
        mock.set_response_height_for::<PrivateDocumentEntries, _>(query, height);
    }
}

#[tokio::test]
async fn should_not_hold_an_identity_reloaded_with_its_marker_cleared() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_before_manager, before) = alice_with(&alice, &bob).await;
    let kept = Arc::new(scan_state_snapshot(&before, &alice.id(), false).await);
    let manager = PlatformWalletManager::new(
        Arc::new(dashpay_sdk(&[&alice, &bob], vec![], classical(), None).await),
        Arc::clone(&kept),
        Arc::new(NoopEventHandler),
    );
    manager.load_from_persistor().await.unwrap();
    #[cfg(feature = "shielded")]
    assert!(
        manager
            .registered_wallet(&before.wallet_id())
            .await
            .private_payments_held()
            .await
    );
    #[cfg(feature = "shielded")]
    let _store = {
        let dir = tempfile::tempdir().unwrap();
        manager
            .configure_shielded(dir.path().join("tree.sqlite"))
            .await
            .unwrap();
        dir
    };
    let restarted = manager.registered_wallet(&before.wallet_id()).await;
    assert!(!restarted.private_payments_held().await);
    assert!(
        restarted
            .test_dashpay()
            .private_contact_readiness(&alice.id())
            .await
            .unwrap()
            .private_payments_restored
    );
    let public = restarted
        .test_dashpay()
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    assert!(
        !matches!(
            public,
            Err(PlatformWalletError::PrivateContactPaymentsNotRestored
                | PlatformWalletError::PrivateContactRequestPending(_))
        ),
        "{public:?}"
    );
}

#[tokio::test]
async fn should_mark_a_private_payment_unresolved_until_it_resolves() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let attesting = || RecordingPersistence::for_scan();
    let marker = |persistence: &RecordingPersistence| {
        last_marker(&persistence.stored.lock().unwrap(), &alice.id())
    };

    let persistence = attesting();
    let (_manager, alice_wallet) = wallet_on(
        Arc::clone(&persistence),
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        vec![],
    )
    .await;
    let marked_when_paid = Arc::new(AtomicBool::new(false));
    let kept = Arc::new(Mutex::new(Vec::new()));
    let pay = {
        let paying = append_entry(&alice_wallet, 0, vec![], &kept);
        let (persistence, marked, alice_id) = (
            Arc::clone(&persistence),
            Arc::clone(&marked_when_paid),
            alice.id(),
        );
        move |entry: BinaryData, started: PaymentStarted| {
            let unresolved = last_marker(&persistence.stored.lock().unwrap(), &alice_id);
            marked.store(unresolved == Some(true), Ordering::SeqCst);
            paying(entry, started)
        }
    };
    alice_wallet
        .test_dashpay()
        .send_private(&alice, &bob, &alice_signer, &alice_crypto, pay)
        .await
        .unwrap();
    assert!(marked_when_paid.load(Ordering::SeqCst));
    assert_eq!(marker(&persistence), Some(false));

    let persistence = attesting();
    let (_manager, alice_wallet) = wallet_on(
        Arc::clone(&persistence),
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        vec![],
    )
    .await;
    let marked_when_paid = Arc::new(AtomicBool::new(false));
    let failing = {
        let (persistence, marked, alice_id) = (
            Arc::clone(&persistence),
            Arc::clone(&marked_when_paid),
            alice.id(),
        );
        move |_: BinaryData, _: PaymentStarted| {
            let unresolved = last_marker(&persistence.stored.lock().unwrap(), &alice_id);
            marked.store(unresolved == Some(true), Ordering::SeqCst);
            std::future::ready(Err::<WaitResult, _>(PlatformWalletError::InvalidParameter(
                "no notes to pay with".to_string(),
            )))
        }
    };
    let refused = alice_wallet
        .test_dashpay()
        .send_private(&alice, &bob, &alice_signer, &alice_crypto, failing)
        .await;
    assert!(refused.is_err(), "{refused:?}");
    assert!(marked_when_paid.load(Ordering::SeqCst));
    assert_eq!(marker(&persistence), Some(false));
}

#[tokio::test]
async fn should_keep_a_restored_hold_for_a_backend_that_no_longer_attests_the_scan_state() {
    let (alice, bob) = participants();
    let (_before_manager, before) = alice_with(&alice, &bob).await;
    let mut kept = scan_state_snapshot(&before, &alice.id(), true).await;
    kept.capabilities = PersistenceCapabilities::NONE;
    let manager = PlatformWalletManager::new(
        Arc::new(dashpay_sdk(&[&alice, &bob], vec![], classical(), None).await),
        Arc::new(kept),
        Arc::new(NoopEventHandler),
    );
    manager.load_from_persistor().await.unwrap();
    let restarted = manager.registered_wallet(&before.wallet_id()).await;
    assert!(restarted.private_payments_held().await);
    managed(&restarted, ALICE, |managed| {
        assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
    })
    .await;
}

#[tokio::test]
async fn should_refuse_a_private_payment_over_a_backend_that_keeps_no_marker() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, alice_wallet) = wallet_on(
        RecordingPersistence::attesting(PersistenceCapabilities::NONE),
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        vec![],
    )
    .await;
    let refused = alice_wallet
        .test_dashpay()
        .send_private(&alice, &bob, &alice_signer, &alice_crypto, no_payment)
        .await;
    assert_matches!(
        refused,
        Err(PlatformWalletError::PrivateContactRecoveryUnsupported)
    );
    assert!(!pending_to(&alice_wallet, ALICE, &bob).await);
}

#[tokio::test]
async fn should_make_a_private_payment_s_marker_durable_before_paying() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();

    let failing = RecordingPersistence::for_scan();
    let (_manager, alice_wallet) = wallet_on(
        Arc::clone(&failing),
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        vec![],
    )
    .await;
    failing.refuse_stores(Some(PersistenceErrorKind::Fatal));
    let refused = alice_wallet
        .test_dashpay()
        .send_private(&alice, &bob, &alice_signer, &alice_crypto, no_payment)
        .await;
    assert_matches!(source_of(&refused), Err(PlatformWalletError::Persistence(message))
            if message.contains("not stored durably"));
    assert!(!pending_to(&alice_wallet, ALICE, &bob).await);

    let persistence = RecordingPersistence::for_scan();
    let (_manager, alice_wallet) = wallet_on(
        Arc::clone(&persistence),
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        vec![],
    )
    .await;
    let durable_when_paid = Arc::new(AtomicBool::new(false));
    let unconfirmed = {
        let (persistence, durable, alice_id) = (
            Arc::clone(&persistence),
            Arc::clone(&durable_when_paid),
            alice.id(),
        );
        move |_: BinaryData, started: PaymentStarted| {
            let marker = last_marker(&persistence.stored.lock().unwrap(), &alice_id);
            durable.store(marker == Some(true), Ordering::SeqCst);
            started.mark();
            std::future::ready(Err::<WaitResult, _>(
                PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "private document create",
                    reason: "the process ends here".to_string(),
                    refusal: None,
                },
            ))
        }
    };
    let sent = alice_wallet
        .test_dashpay()
        .send_private(&alice, &bob, &alice_signer, &alice_crypto, unconfirmed)
        .await;
    assert_matches!(
        sent,
        Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
    );
    assert!(durable_when_paid.load(Ordering::SeqCst));

    let unresolved = last_marker(&persistence.stored.lock().unwrap(), &alice.id()) == Some(true);
    let kept = Arc::new(scan_state_snapshot(&alice_wallet, &alice.id(), unresolved).await);
    let manager = PlatformWalletManager::new(
        Arc::new(dashpay_sdk(&[&alice, &bob], vec![], classical(), None).await),
        kept,
        Arc::new(NoopEventHandler),
    );
    manager.load_from_persistor().await.unwrap();
    let reopened = manager.registered_wallet(&alice_wallet.wallet_id()).await;
    assert!(reopened.private_payments_held().await);
    let public = reopened
        .test_dashpay()
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    assert_matches!(
        public,
        Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
    );
}

#[tokio::test]
async fn should_keep_the_pair_held_when_a_payment_may_have_been_delivered() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let persistence = RecordingPersistence::for_scan();
    let (_manager, alice_wallet) = wallet_on(
        Arc::clone(&persistence),
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        vec![],
    )
    .await;
    let view = alice_wallet.test_dashpay();
    let delivered = |_: BinaryData, started: PaymentStarted| {
        started.mark();
        std::future::ready(Err::<WaitResult, _>(
            PlatformWalletError::ShieldedBroadcastMaybeDelivered("status: Unavailable".to_string()),
        ))
    };
    let sent = view
        .send_private(&alice, &bob, &alice_signer, &alice_crypto, delivered)
        .await;
    assert_matches!(
        sent,
        Err(PlatformWalletError::ShieldedBroadcastMaybeDelivered(_))
    );
    assert!(pending_to(&alice_wallet, ALICE, &bob).await);
    assert_eq!(
        last_marker(&persistence.stored.lock().unwrap(), &alice.id()),
        Some(true)
    );
    let public = view
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    assert_matches!(
            public,
            Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                if recipient == bob.id());
}

fn with_uncompressed_keys(identity: &Identity) -> Identity {
    Identity::V0(IdentityV0 {
        id: identity.id(),
        public_keys: identity
            .public_keys()
            .iter()
            .map(|(id, key)| {
                let mut key = key.clone();
                if key.key_type() == KeyType::ECDSA_SECP256K1 {
                    let point = PublicKey::from_slice(key.data().as_slice()).unwrap();
                    key.set_data(BinaryData::new(point.serialize_uncompressed().to_vec()));
                }
                (*id, key)
            })
            .collect(),
        balance: identity.balance(),
        revision: identity.revision(),
    })
}

#[tokio::test]
async fn should_recover_a_request_sealed_to_an_uncompressed_recipient_key() {
    let alice = identity(ALICE_PHRASE, ALICE);
    let bob = with_uncompressed_keys(&identity(BOB_PHRASE, BOB));
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let alice_signer = signer(ALICE_PHRASE, &alice);
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    let sent = alice_wallet
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            keep_entry(&kept),
        )
        .await;
    assert_matches!(
        source_of(&sent),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    let entry = kept.lock().unwrap().remove(0);

    let (_restored_manager, restored) =
        wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![entry.to_vec()]).await;
    let view = restored.test_dashpay();
    view.scan_four(&alice_crypto).await;
    managed(&restored, ALICE, |managed| {
        assert!(managed.dashpay().outgoing_request(&bob.id()).is_some());
    })
    .await;
    let public = view
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    assert_matches!(
            public,
            Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(recipient))
                if recipient == bob.id());
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_hold_a_pair_from_its_journal_when_its_saved_payment_does_not_read() {
    for damage in [
        "UPDATE shielded_pending_spends SET private_contact_payment = x'01'",
        "UPDATE shielded_pending_spends SET st_bytes = x'0102'",
        "DELETE FROM shielded_pending_spends",
    ] {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let bob_crypto = crypto_for(BOB_PHRASE);
        let bob_signer = signer(BOB_PHRASE, &bob);
        let incoming = public_request(&alice, &bob, 3);
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("tree.sqlite");

        let store = fixtures::open_store(&db_path);
        let before_coordinator = Arc::new(NetworkShieldedCoordinator::new(
            fixtures::mock_sdk(),
            Network::Testnet,
            db_path.clone(),
            store,
        ));
        let (_before_manager, before) = bob_with(&alice, &bob, vec![]).await;
        add_incoming(&before, BOB, &incoming).await;
        let mut kept = snapshot(&before, &bob.id(), BOB_PHRASE).await;
        kept.capabilities = kept
            .capabilities
            .union(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART);
        let kept = Arc::new(kept);
        let subwallet = SubwalletId::new(before.wallet_id(), 0);
        let pay = {
            let store = Arc::clone(before_coordinator.store());
            let (sender, recipient) = (bob.id(), alice.id());
            move |entry: BinaryData, started: PaymentStarted| async move {
                let transition = private_contact_request_payment(entry);
                let payment = PrivateContactPayment {
                    sender: sender.to_buffer(),
                    recipient: recipient.to_buffer(),
                    account_reference: started.account_reference().unwrap(),
                };
                arm_redrive_before_broadcast(
                    &store,
                    subwallet,
                    Some([0x77; 32]),
                    [7; 32],
                    vec![[1; 32]],
                    &transition,
                    "private document create from shielded pool",
                    Some(PaidContactRequest::Private(payment)),
                    Some(&started),
                    0,
                )
                .await?;
                Err::<WaitResult, _>(PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "private document create",
                    reason: "the result wait timed out".to_string(),
                    refusal: None,
                })
            }
        };
        let paid = before
            .test_dashpay()
            .accept_private_contact_request(
                &incoming,
                ShieldedAddressChoice::Give,
                &bob_signer,
                &bob_crypto,
                pay,
            )
            .await;
        assert_matches!(
            paid,
            Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
        );
        drop(before_coordinator);
        rusqlite::Connection::open(&db_path)
            .unwrap()
            .execute(damage, [])
            .unwrap();

        for relaunch in 0..2 {
            let restarted_manager = PlatformWalletManager::new(
                Arc::new(dashpay_sdk(&[&alice, &bob], vec![], classical(), None).await),
                Arc::clone(&kept),
                Arc::new(NoopEventHandler),
            );
            restarted_manager.load_from_persistor().await.unwrap();
            restarted_manager
                .configure_shielded(&db_path)
                .await
                .unwrap();
            let restarted = restarted_manager
                .registered_wallet(&before.wallet_id())
                .await;
            let coordinator = restarted_manager.shielded_coordinator().await.unwrap();
            for pass in 0..2 {
                if pass == 1 {
                    coordinator.sync(true, &CancellationToken::new()).await;
                    restarted
                        .restore_private_contact_payments(&coordinator)
                        .await
                        .unwrap();
                }
                let context = format!("{damage}, relaunch {relaunch}, pass {pass}");
                assert!(!restarted.private_payments_held().await, "{context}");
                let view = restarted.test_dashpay();
                let public = view
                    .send_public(&bob, &alice, &bob_signer, &bob_crypto)
                    .await;
                assert_matches!(
                    public,
                    Err(PlatformWalletError::PrivateContactRequestPending(_)),
                    "{context}: {public:?}"
                );
                let private = view
                    .send_private(&bob, &alice, &bob_signer, &bob_crypto, no_payment)
                    .await;
                assert_matches!(
                    private,
                    Err(PlatformWalletError::PrivateContactRequestPending(_)),
                    "{context}: {private:?}"
                );
                let elsewhere = view
                    .send_contact_request_with_external_signer(
                        &bob.id(),
                        &identifier(0xCC),
                        ContactRequestIntent::First,
                        ShieldedAddressChoice::Give,
                        None,
                        AutoAcceptProofSource::None,
                        &bob_signer,
                        &bob_crypto,
                    )
                    .await;
                assert!(
                    !matches!(
                        elsewhere,
                        Err(PlatformWalletError::PrivateContactRequestPending(_)
                            | PlatformWalletError::PrivateContactPaymentsNotRestored)
                    ),
                    "{context}: {elsewhere:?}"
                );
            }
            let store = Arc::downgrade(coordinator.store());
            drop((coordinator, restarted, restarted_manager));
            tokio::time::timeout(Duration::from_secs(10), async {
                while store.strong_count() > 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
    }
}

fn store_page(start: u64, entries: Vec<Vec<u8>>) -> PrivateDocumentEntries {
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

async fn publish(wallet: &PlatformWallet, start: u64, entries: Vec<Vec<u8>>) {
    let mut sdk = (*wallet.identity().core.sdk).clone();
    expect_store_from(&mut sdk, start, entries).await;
}

async fn expect_store_from(sdk: &mut dash_sdk::Sdk, start: u64, entries: Vec<Vec<u8>>) {
    let contract = dashpay_contract().unwrap();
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
            .unwrap();
    }
}

fn append_entry(
    wallet: &Arc<PlatformWallet>,
    start: u64,
    before: Vec<Vec<u8>>,
    kept: &Arc<Mutex<Vec<BinaryData>>>,
) -> impl FnOnce(
    BinaryData,
    PaymentStarted,
) -> std::pin::Pin<Box<dyn Future<Output = WalletResult<WaitResult>> + Send>>
       + Send {
    let wallet = Arc::clone(wallet);
    let kept = Arc::clone(kept);
    move |entry, started| {
        started.mark();
        Box::pin(async move {
            let mut entries = before;
            entries.push(entry.to_vec());
            publish(&wallet, start, entries).await;
            kept.lock().unwrap().push(entry);
            Ok(paid_wait())
        })
    }
}

/// The wait [`append_entry`] and [`keep_entry`] hand back for a payment: one with everything a
/// wait can carry, so that a send which kept only its metadata does not compare equal.
fn paid_wait() -> WaitResult {
    full_wait_in(
        (),
        ResponseMetadata {
            time_ms: BLOCK_TIME_MS,
            ..Default::default()
        },
    )
}

/// The evidence of a private request, or reply, that [`append_entry`] paid for.
fn private_request_evidence() -> WriteEvidence {
    WriteEvidence::waited(WriteStep::DashPayPrivateContactRequest, paid_wait())
}

fn keep_entry(
    kept: &Arc<Mutex<Vec<BinaryData>>>,
) -> impl FnOnce(BinaryData, PaymentStarted) -> std::future::Ready<WalletResult<WaitResult>> + Send
{
    let kept = Arc::clone(kept);
    move |entry, started| {
        started.mark();
        kept.lock().unwrap().push(entry);
        std::future::ready(Ok(paid_wait()))
    }
}

async fn managed<R>(
    wallet: &PlatformWallet,
    identity_id: [u8; 32],
    read: impl FnOnce(&crate::wallet::identity::ManagedIdentity) -> R,
) -> R {
    let iw = wallet.identity();
    let wm = iw.core.wallet_manager.read().await;
    let managed = wm
        .info(&wallet.wallet_id())
        .identity_manager
        .managed_identity(&Identifier::from(identity_id))
        .unwrap();
    read(managed)
}

#[tokio::test]
async fn should_send_read_and_accept_a_private_contact_request() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let bob_crypto = crypto_for(BOB_PHRASE);
    let alice_signer = signer(ALICE_PHRASE, &alice);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let shielded_address = [0x55; 43];

    let (_alice_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    let given = give_every_contact(shielded_address);
    let sent = alice_wallet
        .test_dashpay()
        .send_private_contact_request(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            Some("Alice".to_string()),
            AutoAcceptProofSource::None,
            &alice_signer,
            &alice_crypto,
            append_entry(&alice_wallet, 0, vec![], &kept),
        )
        .await
        .unwrap();
    drop(given);
    // The payment's wait comes back whole, under the private request's step.
    assert_eq!(
        sent.evidence
            .wait_of(WriteStep::DashPayPrivateContactRequest),
        Some(&paid_wait())
    );
    assert_eq!(sent.evidence, private_request_evidence());
    let sent = sent.value;
    let ContactRequestOutcome::Sent {
        request: sent,
        missing_shielded_address: None,
    } = sent
    else {
        panic!("sent with the address it was given: {sent:?}");
    };
    let entry = kept.lock().unwrap().remove(0);
    assert_eq!(entry.len(), 589);
    assert_eq!(sent.sender_key_index, ENCRYPTION_KEY_ID);
    assert_eq!(sent.recipient_key_index, DECRYPTION_KEY_ID);
    assert_eq!(sent.created_at, BLOCK_TIME_MS);
    assert!(sent.came_privately());
    managed(&alice_wallet, ALICE, |managed| {
        assert_eq!(
            managed.dashpay().sent_contact_requests().get(&bob.id()),
            Some(&sent)
        );
        assert!(
            managed
                .dashpay()
                .private_contact(&bob.id())
                .unwrap()
                .sent_privately
        );
    })
    .await;
    assert_matches!(
        alice_wallet
            .test_dashpay()
            .send_public(&alice, &bob, &alice_signer, &alice_crypto)
            .await,
        Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(recipient))
            if recipient == bob.id());

    let (_bob_manager, bob_wallet) = bob_with(&alice, &bob, vec![entry.to_vec()]).await;
    let bob_view = bob_wallet.test_dashpay();
    let report = bob_view.scan_four(&bob_crypto).await;
    assert_eq!(report.pages_read, 1);
    assert!(report.complete);
    assert_eq!(report.next_position, 1);
    assert_eq!(report.rejected, vec![]);
    let received = managed(&bob_wallet, BOB, |managed| {
        assert_eq!(managed.dashpay().private_contact_requests_position(), 1);
        let private = managed.dashpay().private_contact(&alice.id()).unwrap();
        assert!(private.received_privately);
        assert_eq!(private.shielded_address, Some(shielded_address));
        managed
            .dashpay()
            .incoming_contact_requests()
            .get(&alice.id())
            .cloned()
            .unwrap()
    })
    .await;
    assert_eq!(received.sender_key_index, ENCRYPTION_KEY_ID);
    assert_eq!(received.recipient_key_index, DECRYPTION_KEY_ID);
    assert_eq!(received.account_reference, sent.account_reference);
    assert_eq!(received.created_at, BLOCK_TIME_MS);
    assert!(received.came_privately());
    assert_eq!(received.auto_accept_proof, None);
    let bob_key_path = identity_auth_derivation_path_for_type(
        Network::Testnet,
        KeyDerivationType::ECDSA,
        0,
        DECRYPTION_KEY_ID,
    )
    .unwrap();
    let shared_key = bob_crypto
        .ecdh_shared_secret(
            &bob_key_path,
            &identity_public_key(&alice, ENCRYPTION_KEY_ID).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        decrypt_extended_public_key(&shared_key, &received.encrypted_public_key).unwrap(),
        decrypt_extended_public_key(&shared_key, &sent.encrypted_public_key)
            .expect("Alice's record opens with the same key"),
    );
    assert_eq!(received.encrypted_public_key, sent.encrypted_public_key);
    assert_eq!(
        decrypt_account_label(
            &shared_key,
            received.encrypted_account_label.as_deref().unwrap()
        )
        .unwrap(),
        "Alice"
    );

    assert_matches!(
        bob_view
            .accept_contact_request_with_external_signer(&received, ShieldedAddressChoice::Give, &bob_signer, &bob_crypto)
            .await,
        Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
            if sender == alice.id());

    let reply = Arc::new(Mutex::new(Vec::new()));
    let accepted = bob_view
        .accept_contact_request_replying_in_kind(
            &received,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
            append_entry(&bob_wallet, 1, vec![], &reply),
        )
        .await
        .unwrap();
    // The accept's evidence is that of the reply it paid for.
    assert_eq!(accepted.evidence, private_request_evidence());
    let accepted = accepted.value;
    assert_eq!(accepted.missing_shielded_address, Some(NO_ADDRESS));
    let established = accepted.contact;
    assert_eq!(established.contact_identity_id, alice.id());
    assert_eq!(established.incoming_request, received);
    assert_eq!(reply.lock().unwrap().len(), 1);
    managed(&bob_wallet, BOB, |managed| {
        let private = managed.dashpay().private_contact(&alice.id()).unwrap();
        assert!(private.received_privately && private.sent_privately);
    })
    .await;
    {
        let iw = bob_wallet.identity();
        let wm = iw.core.wallet_manager.read().await;
        let info = wm.info(&bob_wallet.wallet_id());
        assert!(info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .contains_key(&DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: BOB,
                friend_identity_id: ALICE,
            }));
    }

    {
        let iw = bob_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let managed = wm
            .info_mut(&bob_wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&bob.id())
            .unwrap();
        managed.ignore_sender(&alice.id());
        assert_eq!(managed.dashpay().private_contact_requests_position(), 2);
        managed.unignore_sender(&alice.id());
        assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
    }
}

fn public_request(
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

#[tokio::test]
async fn should_accept_a_public_request_replying_in_kind() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let incoming = public_request(&alice, &bob, 3);
    let add = |wallet: Arc<PlatformWallet>, requests: Vec<(bool, ContactRequest)>| async move {
        let iw = wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let managed = wm
            .info_mut(&wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&Identifier::from(BOB))
            .unwrap();
        for (incoming, request) in requests {
            if incoming {
                managed
                    .add_incoming_contact_request(request, &iw.persister)
                    .unwrap();
            } else {
                managed
                    .add_sent_contact_request(request, &iw.persister)
                    .unwrap();
            }
        }
    };

    let (_manager, reciprocated) = bob_with(&alice, &bob, vec![]).await;
    add(
        Arc::clone(&reciprocated),
        vec![
            (true, incoming.clone()),
            (false, public_request(&bob, &alice, 4)),
        ],
    )
    .await;
    let paid = Arc::new(Mutex::new(Vec::new()));
    let established = reciprocated
        .test_dashpay()
        .accept_contact_request_replying_in_kind(
            &incoming,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
            keep_entry(&paid),
        )
        .await
        .unwrap()
        .value;
    assert_eq!(established.contact.contact_identity_id, alice.id());
    // The reply was sent before, and this call knows nothing of it
    assert_eq!(established.missing_shielded_address, None);
    assert!(paid.lock().unwrap().is_empty());

    let (_manager, fresh) = bob_with(&alice, &bob, vec![]).await;
    add(Arc::clone(&fresh), vec![(true, incoming.clone())]).await;
    let paid = Arc::new(Mutex::new(Vec::new()));
    let result = fresh
        .test_dashpay()
        .accept_contact_request_replying_in_kind(
            &incoming,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
            keep_entry(&paid),
        )
        .await;
    assert_matches!(&result, Err(error)
            if !matches!(error, PlatformWalletError::PrivateContactRequestNeedsPrivateReply(_)));
    assert!(paid.lock().unwrap().is_empty());

    let carol = identity(ALICE_PHRASE, [0xC1; 32]);
    let mut unknown = public_request(&carol, &bob, 5);
    unknown.core_height_created_at = 0;
    let paid = Arc::new(Mutex::new(Vec::new()));
    assert_matches!(
        fresh
            .test_dashpay()
            .accept_contact_request_replying_in_kind(
                &unknown, ShieldedAddressChoice::Give,
                &bob_signer,
                &bob_crypto,
                keep_entry(&paid),
            )
            .await,
        Err(PlatformWalletError::ContactRequestNotFound(sender)) if sender == carol.id());
    assert!(paid.lock().unwrap().is_empty());
}

#[tokio::test]
async fn should_recover_a_sent_private_contact_request_from_the_store() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();

    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    let sent = alice_wallet
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            append_entry(&alice_wallet, 0, vec![], &kept),
        )
        .await
        .unwrap();
    let entry = kept.lock().unwrap().remove(0);

    let (_restored_manager, restored) =
        wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![entry.to_vec()]).await;
    let report = restored.test_dashpay().scan_four(&alice_crypto).await;
    assert_eq!(report.requests, vec![sent.clone()]);
    managed(&restored, ALICE, |managed| {
        assert_eq!(
            managed.dashpay().sent_contact_requests().get(&bob.id()),
            Some(&sent)
        );
    })
    .await;
}

/// A wallet restored from its seed read the request it sent through a key exchange first. The older
/// one it finds then gave the contact a key of a Core account. The read does not pass the entry
/// before that account is on file, and nothing is left for the user to unlock.
#[tokio::test]
async fn should_build_the_receiving_account_of_an_older_request_behind_one_through_an_exchange() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    alice_wallet
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            append_entry(&alice_wallet, 0, vec![], &kept),
        )
        .await
        .unwrap();
    let entry = kept.lock().unwrap().remove(0);
    let (_restored_manager, restored) =
        wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![entry.to_vec()]).await;
    track_through_key_exchange(&restored, &alice, &alice, &bob).await;
    let crypto = HookedCrypto::new(ALICE_PHRASE);

    crypto
        .withholds_contact_accounts
        .store(true, Ordering::SeqCst);
    let report = restored.test_dashpay().scan_four(&crypto).await;
    assert_eq!(report.unpersisted_identities, vec![alice.id()]);
    managed(&restored, ALICE, |managed| {
        assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
    })
    .await;

    crypto
        .withholds_contact_accounts
        .store(false, Ordering::SeqCst);
    let report = restored.test_dashpay().scan_four(&crypto).await;
    assert!(report.complete, "{report:?}");
    let iw = restored.identity();
    assert_eq!(iw.dashpay().pending_contact_crypto_count().await, 0);
    let info = iw.core.ledger().read().await.unwrap();
    assert!(has_receiving_account(
        &info.core_wallet,
        &alice.id(),
        &bob.id()
    ));
    let managed = info.identity_manager.managed_identity(&alice.id()).unwrap();
    assert_eq!(managed.dashpay().private_contact_requests_position(), 1);
    assert!(managed
        .dashpay()
        .outgoing_request(&bob.id())
        .is_some_and(ContactRequest::came_through_key_exchange));
}

#[tokio::test]
async fn should_report_only_the_requests_a_sync_recorded() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let bob_crypto = crypto_for(BOB_PHRASE);
    let alice_signer = signer(ALICE_PHRASE, &alice);
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    alice_wallet
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            append_entry(&alice_wallet, 0, vec![], &kept),
        )
        .await
        .unwrap();
    let entry = kept.lock().unwrap().remove(0);

    let (_bob_manager, bob_wallet) = bob_with(&alice, &bob, vec![entry.to_vec()]).await;
    let set_ignored = |ignored: bool| {
        let bob_wallet = Arc::clone(&bob_wallet);
        let alice_id = alice.id();
        let bob_id = bob.id();
        async move {
            let iw = bob_wallet.identity();
            let mut wm = iw.core.wallet_manager.write().await;
            let managed = wm.info_mut(&bob_wallet.wallet_id()).managed_mut(&bob_id);
            if ignored {
                managed.ignore_sender(&alice_id);
            } else {
                managed.unignore_sender(&alice_id);
            }
        }
    };

    set_ignored(true).await;
    let report = bob_wallet.test_dashpay().scan_four(&bob_crypto).await;
    assert_eq!(report.requests, vec![]);
    assert_eq!(report.rejected, vec![]);

    set_ignored(false).await;
    let report = bob_wallet.test_dashpay().scan_four(&bob_crypto).await;
    assert_eq!(report.requests.len(), 1, "{:?}", report.requests);
    assert_eq!(report.requests[0].sender_id, alice.id());
    managed(&bob_wallet, BOB, |managed| {
        assert_eq!(
            managed.dashpay().incoming_request(&alice.id()),
            Some(&report.requests[0])
        );
    })
    .await;
}

#[tokio::test]
async fn should_send_one_private_request_to_a_recipient_at_a_time() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let view = alice_wallet.test_dashpay();
    macro_rules! send {
        ($pay:expr) => {
            view.send_private(&alice, &bob, &alice_signer, &alice_crypto, $pay)
                .await
        };
    }
    let pending = |result: &WalletResult<ContactRequest>| matches!(source_of(result), Err(PlatformWalletError::PrivateContactRequestPending(id)) if *id == bob.id());

    let failed = send!(
        |_, _| std::future::ready(Err(PlatformWalletError::InvalidIdentityData(
            "no notes".to_string()
        )))
    );
    assert!(!pending(&failed), "{failed:?}");

    let kept = Arc::new(Mutex::new(Vec::new()));
    let first = send!(keep_entry(&kept));
    assert!(pending(&first), "{first:?}");
    let entry = kept.lock().unwrap().remove(0);

    let paid_again = Arc::new(Mutex::new(Vec::new()));
    let second = send!(keep_entry(&paid_again));
    assert!(pending(&second), "{second:?}");
    assert!(paid_again.lock().unwrap().is_empty());

    publish(&alice_wallet, 0, vec![entry.to_vec()]).await;
    view.scan_four(&alice_crypto).await;
    managed(&alice_wallet, ALICE, |managed| {
        assert!(!managed.dashpay().private_reply_pending(&bob.id()));
        assert!(managed.dashpay().outgoing_request(&bob.id()).is_some());
    })
    .await;
}

#[tokio::test]
async fn should_keep_an_unconfirmed_private_request_pending() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let result = alice_wallet
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            |_, started: PaymentStarted| {
                started.mark();
                std::future::ready(Err(PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "private document create",
                    reason: "the proof fetch timed out".to_string(),
                    refusal: None,
                }))
            },
        )
        .await;
    assert_matches!(
        result,
        Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
    );
    managed(&alice_wallet, ALICE, |managed| {
        assert!(managed.dashpay().private_reply_pending(&bob.id()));
    })
    .await;
    assert_matches!(
        alice_wallet
            .test_dashpay()
            .send_public(&alice, &bob, &alice_signer, &alice_crypto)
            .await,
        Err(PlatformWalletError::PrivateContactRequestPending(recipient))
            if recipient == bob.id());
}

/// A signer whose signatures never come, as a host's prompt the user never
/// answers: it notes that it was asked.
#[derive(Debug)]
struct StalledSigner {
    inner: simple_signer::signer::SimpleSigner,
    asked: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for StalledSigner {
    async fn sign(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        self.asked.store(true, Ordering::SeqCst);
        std::future::pending().await
    }

    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.inner.sign_create_witness(key, data).await
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.inner.can_sign_with(key)
    }
}

async fn set_identity_known(wallet: &PlatformWallet, identity: &Identity, known: bool) {
    let mut sdk = (*wallet.identity().core.sdk).clone();
    let mut mock = sdk.mock();
    mock.remove_fetch_expectation::<Identity, _>(identity.id())
        .await;
    if known {
        mock.expect_fetch(identity.id(), Some(identity.clone()))
            .await
            .unwrap();
    }
}

async fn pending_to(wallet: &PlatformWallet, identity_id: [u8; 32], recipient: &Identity) -> bool {
    managed(wallet, identity_id, |managed| {
        managed.dashpay().private_reply_pending(&recipient.id())
    })
    .await
}

/// A signer counting the signatures it makes.
#[derive(Debug)]
struct CountingSigner {
    inner: simple_signer::signer::SimpleSigner,
    signed: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for CountingSigner {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        self.signed.fetch_add(1, Ordering::SeqCst);
        self.inner.sign(key, data).await
    }
    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.inner.sign_create_witness(key, data).await
    }
    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.inner.can_sign_with(key)
    }
}

async fn expect_dashpay_nonce(wallet: &PlatformWallet, sender: &Identity, nonce: u64) {
    let mut sdk = (*wallet.identity().core.sdk).clone();
    let key = (sender.id(), dashpay_contract().unwrap().id());
    sdk.mock()
        .remove_fetch_expectation::<IdentityContractNonceFetcher, _>(key)
        .await;
    sdk.mock()
        .expect_fetch(key, Some(IdentityContractNonceFetcher(nonce)))
        .await
        .unwrap();
}

async fn expect_sent_request(
    wallet: &PlatformWallet,
    sender: &Identity,
    recipient: &Identity,
    account_reference: u32,
    document: Option<Document>,
) {
    use dpp::document::DocumentV0Getters;

    let mut sdk = (*wallet.identity().core.sdk).clone();
    let mut documents = Documents::new();
    if let Some(document) = document {
        documents.insert(document.id(), Some(document));
    }
    sdk.mock()
        .expect_fetch_many::<Identifier, Document, _, Documents>(
            sent_contact_request_query(&sender.id(), &recipient.id(), account_reference).unwrap(),
            Some(documents),
        )
        .await
        .unwrap();
}

fn sent_request_document(
    sender: &Identity,
    recipient: &Identity,
    account_reference: u32,
) -> Document {
    Document::V0(DocumentV0 {
        id: identifier(0x5E),
        owner_id: sender.id(),
        properties: BTreeMap::from([
            (
                "toUserId".to_string(),
                Value::Identifier(recipient.id().to_buffer()),
            ),
            ("senderKeyIndex".to_string(), Value::U32(ENCRYPTION_KEY_ID)),
            (
                "recipientKeyIndex".to_string(),
                Value::U32(DECRYPTION_KEY_ID),
            ),
            (
                "accountReference".to_string(),
                Value::U32(account_reference),
            ),
            ("encryptedPublicKey".to_string(), Value::Bytes(vec![7; 96])),
        ]),
        created_at: Some(BLOCK_TIME_MS),
        created_at_core_block_height: Some(100),
        ..Default::default()
    })
}

async fn unconfirmed_to(
    wallet: &PlatformWallet,
    sender: [u8; 32],
    recipient: &Identity,
) -> Option<(StateTransition, u32)> {
    managed(wallet, sender, |managed| {
        managed
            .dashpay()
            .unconfirmed_public_request(&recipient.id())
            .map(|held| (held.transition.clone(), held.account_reference))
    })
    .await
}

async fn broadcasts_of(wallet: &PlatformWallet, transition: &StateTransition) -> usize {
    use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;

    let mut sdk = (*wallet.identity().core.sdk).clone();
    let request = transition.broadcast_request_for_state_transition().unwrap();
    let count = sdk.mock().request_count(&request).await;
    count
}

async fn track_incoming(wallet: &PlatformWallet, request: &ContactRequest) {
    let iw = wallet.identity();
    let mut wm = iw.core.wallet_manager.write().await;
    wm.info_mut(&wallet.wallet_id())
        .managed_mut(&request.recipient_id)
        .add_incoming_contact_request(request.clone(), &iw.persister)
        .unwrap();
}

#[tokio::test]
async fn should_hold_an_unconfirmed_public_accept_until_proof_settles_it() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let signed = Arc::new(AtomicUsize::new(0));
    let alice_signer = CountingSigner {
        inner: signer(ALICE_PHRASE, &alice),
        signed: Arc::clone(&signed),
    };
    let request = public_request(&bob, &alice, 0);

    for recorded in [true, false] {
        let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
        track_incoming(&alice_wallet, &request).await;
        expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
        let view = alice_wallet.test_dashpay();

        let accepted = view
            .accept_contact_request_with_external_signer(
                &request,
                ShieldedAddressChoice::Give,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert_matches!(&accepted, Err(PlatformWalletError::Sdk(error))
                if error.is_state_transition_result_unconfirmed());
        assert!(view
            .public_contact_request_unconfirmed(&alice.id(), &bob.id())
            .await
            .unwrap());
        assert!(!view
            .private_pair_held(&alice.id(), &bob.id())
            .await
            .unwrap());
        let (_, reference) = unconfirmed_to(&alice_wallet, ALICE, &bob).await.unwrap();

        let _ = view.sync_contact_requests_reporting().await;
        assert!(view
            .public_contact_request_unconfirmed(&alice.id(), &bob.id())
            .await
            .unwrap());
        let signatures = signed.load(Ordering::SeqCst);
        let again = view
            .accept_contact_request_with_external_signer(
                &request,
                ShieldedAddressChoice::Give,
                &alice_signer,
                &alice_crypto,
            )
            .await;
        assert_matches!(source_of(&again), Err(PlatformWalletError::PublicContactRequestUnconfirmed(recipient))
                if *recipient == bob.id());
        assert_eq!(signed.load(Ordering::SeqCst), signatures);

        if recorded {
            expect_sent_request(
                &alice_wallet,
                &alice,
                &bob,
                reference,
                Some(sent_request_document(&alice, &bob, reference)),
            )
            .await;
            let _ = view.sync_contact_requests_reporting().await;
            assert!(!view
                .public_contact_request_unconfirmed(&alice.id(), &bob.id())
                .await
                .unwrap());
            managed(&alice_wallet, ALICE, |managed| {
                assert_eq!(
                    managed
                        .dashpay()
                        .outgoing_request(&bob.id())
                        .map(|request| request.account_reference),
                    Some(reference)
                );
            })
            .await;
        } else {
            expect_dashpay_nonce(&alice_wallet, &alice, 4).await;
            expect_sent_request(&alice_wallet, &alice, &bob, reference, None).await;
            let _ = view.sync_contact_requests_reporting().await;
            assert!(!view
                .public_contact_request_unconfirmed(&alice.id(), &bob.id())
                .await
                .unwrap());
            managed(&alice_wallet, ALICE, |managed| {
                assert!(managed.dashpay().outgoing_request(&bob.id()).is_none());
            })
            .await;
            let fresh = view
                .accept_contact_request_with_external_signer(
                    &request,
                    ShieldedAddressChoice::Give,
                    &alice_signer,
                    &alice_crypto,
                )
                .await;
            assert!(
                signed.load(Ordering::SeqCst) > signatures,
                "a fresh accept signs: {fresh:?}"
            );
            assert_matches!(&fresh, Err(PlatformWalletError::Sdk(error))
                    if error.is_state_transition_result_unconfirmed());
        }
    }
}

#[tokio::test]
async fn should_broadcast_an_unconfirmed_public_request_again_as_its_own_bytes() {
    use dash_sdk::query_types::{Documents, IdentityContractNonceFetcher};

    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let signed = Arc::new(AtomicUsize::new(0));
    let alice_signer = CountingSigner {
        inner: signer(ALICE_PHRASE, &alice),
        signed: Arc::clone(&signed),
    };
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
    let view = alice_wallet.test_dashpay();
    let sent = view
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    assert_matches!(&sent, Err(PlatformWalletError::Sdk(error))
            if error.is_state_transition_result_unconfirmed());
    assert_eq!(
        sent.as_ref().unwrap_err().payment_delivery(),
        crate::PaymentDelivery::MaybeSent
    );
    let signatures = signed.load(Ordering::SeqCst);
    let (transition, reference) = unconfirmed_to(&alice_wallet, ALICE, &bob).await.unwrap();
    expect_sent_request(&alice_wallet, &alice, &bob, reference, None).await;

    let before = broadcasts_of(&alice_wallet, &transition).await;
    assert!(before > 0);
    let _ = view.sync_contact_requests_reporting().await;
    let after = broadcasts_of(&alice_wallet, &transition).await;
    assert!(after > before);
    assert_eq!(signed.load(Ordering::SeqCst), signatures);
    assert_eq!(
        unconfirmed_to(&alice_wallet, ALICE, &bob).await,
        Some((transition.clone(), reference))
    );

    expect_dashpay_nonce(&alice_wallet, &alice, 4).await;
    let mut sdk = (*alice_wallet.identity().core.sdk).clone();
    sdk.mock()
        .set_response_height_of::<IdentityContractNonceFetcher>(10)
        .set_response_height_of::<Documents>(9);
    let _ = view.sync_contact_requests_reporting().await;
    assert!(view
        .public_contact_request_unconfirmed(&alice.id(), &bob.id())
        .await
        .unwrap());
    assert_eq!(broadcasts_of(&alice_wallet, &transition).await, after);

    sdk.mock().set_response_height_of::<Documents>(10);
    let _ = view.sync_contact_requests_reporting().await;
    assert!(!view
        .public_contact_request_unconfirmed(&alice.id(), &bob.id())
        .await
        .unwrap());
}

async fn unconfirmed_public_request(
    alice: &Identity,
    bob: &Identity,
    signer: &impl Signer<IdentityPublicKey>,
    crypto: &SeedCryptoProvider,
) -> (
    PlatformWalletManager<NoPersistence>,
    Arc<PlatformWallet>,
    StateTransition,
    u32,
) {
    unconfirmed_public_request_on(Arc::new(NoPersistence), alice, bob, signer, crypto).await
}

async fn unconfirmed_public_request_on<P: PlatformWalletPersistence + 'static>(
    persistence: Arc<P>,
    alice: &Identity,
    bob: &Identity,
    signer: &impl Signer<IdentityPublicKey>,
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
    let sent = alice_wallet
        .test_dashpay()
        .send_contact_request_with_external_signer(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            signer,
            crypto,
        )
        .await;
    assert_matches!(&sent, Err(PlatformWalletError::Sdk(error))
            if error.is_state_transition_result_unconfirmed());
    let (transition, reference) = unconfirmed_to(&alice_wallet, ALICE, bob).await.unwrap();
    (manager, alice_wallet, transition, reference)
}

#[tokio::test]
async fn should_broadcast_an_unconfirmed_public_request_again_only_while_its_pair_is_clear() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();

    for came_privately in [true, false] {
        let (_manager, alice_wallet, transition, reference) =
            unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
        expect_sent_request(&alice_wallet, &alice, &bob, reference, None).await;
        let view = alice_wallet.test_dashpay();
        let sent_once = broadcasts_of(&alice_wallet, &transition).await;
        assert!(sent_once > 0);

        view.settle_unconfirmed_public_request(&alice.id(), &bob.id(), false)
            .await
            .unwrap();
        assert_eq!(broadcasts_of(&alice_wallet, &transition).await, sent_once);

        if came_privately {
            track_incoming(
                &alice_wallet,
                &ContactRequest::new(
                    bob.id(),
                    alice.id(),
                    ENCRYPTION_KEY_ID,
                    DECRYPTION_KEY_ID,
                    0,
                    vec![7; 96],
                    0,
                    BLOCK_TIME_MS,
                ),
            )
            .await;
        } else {
            let iw = alice_wallet.identity();
            let mut wm = iw.core.wallet_manager.write().await;
            let managed = wm
                .info_mut(&alice_wallet.wallet_id())
                .identity_manager
                .managed_identity_mut(&alice.id())
                .unwrap();
            let carol = identifier(9);
            managed.ignore_sender(&carol);
            managed.unignore_sender(&carol);
            assert!(managed.dashpay().private_store_read_rewound());
        }
        let _ = view.sync_contact_requests_reporting().await;
        assert_eq!(
            broadcasts_of(&alice_wallet, &transition).await,
            sent_once,
            "not broadcast again ({came_privately})"
        );
        assert_eq!(
            unconfirmed_to(&alice_wallet, ALICE, &bob).await,
            Some((transition.clone(), reference)),
            "the request stays held ({came_privately})"
        );

        if !came_privately {
            view.scan_four(&alice_crypto).await;
            let _ = view.sync_contact_requests_reporting().await;
            assert!(broadcasts_of(&alice_wallet, &transition).await > sent_once);
        }
    }
}

#[tokio::test]
async fn should_refuse_a_second_public_send_while_one_is_being_sent() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let signed = Arc::new(AtomicUsize::new(0));
    let alice_signer = CountingSigner {
        inner: signer(ALICE_PHRASE, &alice),
        signed: Arc::clone(&signed),
    };
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
    let view = alice_wallet.test_dashpay();

    let first = view
        .claim_public_pair(&alice.id(), &bob.id(), &OlderRequestAskedFor::First, false)
        .await
        .unwrap()
        .claimed();
    let second = view
        .claim_public_pair(&alice.id(), &bob.id(), &OlderRequestAskedFor::First, false)
        .await;
    assert!(
        matches!(
            source_of(&second),
            Err(PlatformWalletError::PublicContactRequestUnconfirmed(recipient))
                if *recipient == bob.id()),
        "{:?}",
        second.err()
    );
    let blocked = second.as_ref().err().unwrap();
    assert_eq!(blocked.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert!(!blocked.is_retryable());
    let sent = view
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    assert_matches!(
            source_of(&sent),
            Err(PlatformWalletError::PublicContactRequestUnconfirmed(recipient))
                if *recipient == bob.id());
    assert_eq!(signed.load(Ordering::SeqCst), 0);
    managed(&alice_wallet, ALICE, |managed| {
        assert!(managed.dashpay().public_contact_request_claimed(&bob.id()));
    })
    .await;

    first.release().await;
    let third = view
        .claim_public_pair(&alice.id(), &bob.id(), &OlderRequestAskedFor::First, false)
        .await;
    assert!(
        matches!(third, Ok(PublicPairClaim::Claimed(_))),
        "the pair is free once the first send ends: {:?}",
        third.err()
    );
}

#[tokio::test]
async fn should_class_a_failed_dashpay_contract_read_as_not_sent() {
    /// Holds DashPay for the private store read, the first lookup, and
    /// fails every lookup after it.
    struct FailsAfterTheStoreRead {
        dashpay: Arc<DataContract>,
        answered: AtomicBool,
    }
    impl ContextProvider for FailsAfterTheStoreRead {
        fn get_data_contract(
            &self,
            _id: &Identifier,
            _platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            if self.answered.swap(true, Ordering::SeqCst) {
                Err(ContextProviderError::Generic(
                    "contract store offline".into(),
                ))
            } else {
                Ok(Some(Arc::clone(&self.dashpay)))
            }
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            Err(ContextProviderError::Config(
                "no quorum keys in this test".into(),
            ))
        }

        fn get_platform_activation_height(&self) -> Result<u32, ContextProviderError> {
            Ok(1)
        }
    }

    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let signed = Arc::new(AtomicUsize::new(0));
    let alice_signer = CountingSigner {
        inner: signer(ALICE_PHRASE, &alice),
        signed: Arc::clone(&signed),
    };
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    alice_wallet
        .identity()
        .core
        .sdk
        .set_context_provider(FailsAfterTheStoreRead {
            dashpay: dashpay_contract().unwrap(),
            answered: AtomicBool::new(false),
        })
        .unwrap();

    let error = alice_wallet
        .test_dashpay()
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await
        .unwrap_err();
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::Sdk(dash_sdk::Error::ContextProviderError(
            ContextProviderError::Generic(_)
        ))
    );
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert_eq!(signed.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn should_return_the_unconfirmed_request_a_retry_finds_on_platform() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let signed = Arc::new(AtomicUsize::new(0));
    let alice_signer = CountingSigner {
        inner: signer(ALICE_PHRASE, &alice),
        signed: Arc::clone(&signed),
    };
    let (_manager, alice_wallet, transition, reference) =
        unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
    let view = alice_wallet.test_dashpay();
    let signatures = signed.load(Ordering::SeqCst);
    let broadcasts = broadcasts_of(&alice_wallet, &transition).await;

    expect_sent_request(
        &alice_wallet,
        &alice,
        &bob,
        reference,
        Some(sent_request_document(&alice, &bob, reference)),
    )
    .await;
    let retried = view
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await
        .unwrap();
    assert_eq!(retried.account_reference, reference);
    assert_eq!(signed.load(Ordering::SeqCst), signatures);
    assert_eq!(broadcasts_of(&alice_wallet, &transition).await, broadcasts);
    assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());
    managed(&alice_wallet, ALICE, |managed| {
        assert_eq!(
            managed
                .dashpay()
                .outgoing_request(&bob.id())
                .map(|request| request.account_reference),
            Some(reference)
        );
    })
    .await;
}

/// The end of a public send, once its document is proved: the request is recorded, and the result says
/// why it carries no shielded address, or nothing where it carries one, and hands back what the wait
/// established, whole, under the request's step. The mock network answers no wait, so the send is
/// taken up here after it, with the wait's result.
#[tokio::test]
async fn should_give_why_a_public_request_that_was_sent_carries_no_shielded_address() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    for missing in [Some(NO_ADDRESS), None] {
        let (_manager, wallet) = alice_with(&alice, &bob).await;
        let view = wallet.test_dashpay();
        let xpub = view
            .receiving_xpub_for(&alice.id(), &bob.id(), 0, &alice_crypto)
            .await
            .unwrap();
        let sent = view
            .record_confirmed_public_request(
                (&alice.id(), &bob.id()),
                (ENCRYPTION_KEY_ID, DECRYPTION_KEY_ID),
                7,
                full_wait(sent_request_document(&alice, &bob, 7)),
                (0, xpub),
                missing,
            )
            .await
            .unwrap();
        let step = WriteStep::DashPayContactRequest;
        assert_eq!(sent.evidence.wait_of(step), Some(&full_wait(())));
        assert_eq!(sent.evidence, WriteEvidence::waited(step, full_wait(())));
        let outcome = sent.value;
        let ContactRequestOutcome::Sent {
            request,
            missing_shielded_address,
        } = outcome
        else {
            panic!("this call sent it: {outcome:?}");
        };
        assert_eq!(missing_shielded_address, missing);
        managed(&wallet, ALICE, |managed| {
            assert_eq!(
                managed.dashpay().outgoing_request(&bob.id()),
                Some(&request)
            );
        })
        .await;
    }
}

/// A private request asked for while a public one to the contact had no proved outcome: the read
/// the send starts with finds the public request on Platform. The wallet records it as sent and
/// refuses the private send, nothing signed or paid, saying the relationship is public already.
/// The pair is free after that: nothing holds it for the public or for a private request.
#[tokio::test]
async fn should_refuse_a_private_send_that_finds_the_unconfirmed_public_request_delivered() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let signed = Arc::new(AtomicUsize::new(0));
    let alice_signer = CountingSigner {
        inner: signer(ALICE_PHRASE, &alice),
        signed: Arc::clone(&signed),
    };
    let (_manager, alice_wallet, transition, reference) =
        unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
    expect_sent_request(
        &alice_wallet,
        &alice,
        &bob,
        reference,
        Some(sent_request_document(&alice, &bob, reference)),
    )
    .await;
    let signatures = signed.load(Ordering::SeqCst);
    let broadcasts = broadcasts_of(&alice_wallet, &transition).await;

    let paid = Arc::new(Mutex::new(Vec::new()));
    let refused = alice_wallet
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            keep_entry(&paid),
        )
        .await;
    assert_matches!(
        &refused,
        Err(PlatformWalletError::PublicContactRequestAlreadyDelivered(recipient))
            if *recipient == bob.id()
    );
    let refusal = refused.as_ref().unwrap_err();
    assert_eq!(refusal.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert!(!refusal.is_retryable());
    assert!(paid.lock().unwrap().is_empty(), "nothing is paid");
    assert_eq!(
        signed.load(Ordering::SeqCst),
        signatures,
        "nothing is signed"
    );
    assert_eq!(broadcasts_of(&alice_wallet, &transition).await, broadcasts);

    assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());
    assert!(!pending_to(&alice_wallet, ALICE, &bob).await);
    managed(&alice_wallet, ALICE, |managed| {
        let recorded = managed
            .dashpay()
            .outgoing_request(&bob.id())
            .expect("the public request is recorded as sent");
        assert_eq!(recorded.account_reference, reference);
        assert!(!recorded.came_privately());
    })
    .await;

    // Told so, the user asks again: this one is sent and paid, beside the public request.
    let again = alice_wallet
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            keep_entry(&paid),
        )
        .await;
    assert_matches!(
        source_of(&again),
        Err(PlatformWalletError::PrivateContactRequestPending(recipient))
            if *recipient == bob.id(),
        "paid, and not read back yet: {again:?}"
    );
    assert_eq!(paid.lock().unwrap().len(), 1, "the second send pays");
    assert!(signed.load(Ordering::SeqCst) > signatures);
}

/// The wallet tracks a newer request to the contact than the public one it holds as unconfirmed,
/// and the read a private send starts with finds the held one on Platform. The newer request
/// stays the one tracked, and the send is refused all the same, nothing signed or paid: the held
/// request was delivered, so the two identities are linked on chain.
#[tokio::test]
async fn should_refuse_a_private_send_that_finds_the_held_public_request_delivered_beside_a_newer_one(
) {
    use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;

    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let signed = Arc::new(AtomicUsize::new(0));
    let alice_signer = CountingSigner {
        inner: signer(ALICE_PHRASE, &alice),
        signed: Arc::clone(&signed),
    };
    let (_manager, alice_wallet, _transition, reference) =
        unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
    expect_sent_request(
        &alice_wallet,
        &alice,
        &bob,
        reference,
        Some(sent_request_document(&alice, &bob, reference)),
    )
    .await;
    let newer = reference + (1 << ACCOUNT_REFERENCE_VERSION_SHIFT);
    {
        let iw = alice_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&alice_wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap()
            .add_sent_contact_request(public_request(&alice, &bob, newer), &iw.persister)
            .unwrap();
    }
    let signatures = signed.load(Ordering::SeqCst);

    let paid = Arc::new(Mutex::new(Vec::new()));
    let refused = alice_wallet
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            keep_entry(&paid),
        )
        .await;
    assert_matches!(
        &refused,
        Err(PlatformWalletError::PublicContactRequestAlreadyDelivered(recipient))
            if *recipient == bob.id()
    );
    assert!(paid.lock().unwrap().is_empty(), "nothing is paid");
    assert_eq!(
        signed.load(Ordering::SeqCst),
        signatures,
        "nothing is signed"
    );
    assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());
    managed(&alice_wallet, ALICE, |managed| {
        assert_eq!(
            managed
                .dashpay()
                .outgoing_request(&bob.id())
                .map(|request| request.account_reference),
            Some(newer),
            "the newer request stays the one tracked"
        );
    })
    .await;
}

#[tokio::test]
async fn should_record_nothing_from_a_settle_whose_hold_was_settled_meanwhile() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();

    for sent_since in [true, false] {
        let (_manager, alice_wallet, _transition, reference) =
            unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
        expect_sent_request(
            &alice_wallet,
            &alice,
            &bob,
            reference,
            Some(sent_request_document(&alice, &bob, reference)),
        )
        .await;
        let view = alice_wallet.test_dashpay();

        let gate = alice_wallet.generation().teardown_guard().await;
        let (alice_id, bob_id) = (alice.id(), bob.id());
        let mut settling =
            Box::pin(view.settle_unconfirmed_public_request(&alice_id, &bob_id, true));
        assert!(
            tokio::time::timeout(Duration::from_millis(300), &mut settling)
                .await
                .is_err()
        );
        {
            let iw = alice_wallet.identity();
            let mut wm = iw.core.wallet_manager.write().await;
            let managed = wm
                .info_mut(&alice_wallet.wallet_id())
                .managed_mut(&alice_id);
            let attempt = managed
                .dashpay()
                .unconfirmed_public_request(&bob_id)
                .unwrap()
                .attempt;
            managed
                .add_sent_contact_request(public_request(&alice, &bob, reference), &iw.persister)
                .unwrap();
            managed.settle_unconfirmed_public_request(&bob_id, attempt);
            if sent_since {
                managed
                    .add_sent_contact_request(
                        public_request(&alice, &bob, reference + 1),
                        &iw.persister,
                    )
                    .unwrap();
            }
        }
        drop(gate);

        let settled = settling.await.unwrap();
        let tracked = if sent_since { reference + 1 } else { reference };
        assert_eq!(
            settled.map(|request| request.account_reference),
            (!sent_since).then_some(reference)
        );
        managed(&alice_wallet, ALICE, |managed| {
            assert_eq!(
                managed
                    .dashpay()
                    .outgoing_request(&bob_id)
                    .map(|request| request.account_reference),
                Some(tracked),
                "sent since: {sent_since}"
            );
        })
        .await;
    }
}

#[tokio::test]
async fn should_keep_a_newer_tracked_request_when_a_settle_finds_the_held_one() {
    use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;

    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, alice_wallet, _transition, reference) =
        unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
    expect_sent_request(
        &alice_wallet,
        &alice,
        &bob,
        reference,
        Some(sent_request_document(&alice, &bob, reference)),
    )
    .await;
    let newer = reference + (1 << ACCOUNT_REFERENCE_VERSION_SHIFT);
    {
        let iw = alice_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&alice_wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap()
            .add_sent_contact_request(public_request(&alice, &bob, newer), &iw.persister)
            .unwrap();
    }
    assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_some());

    let settled = alice_wallet
        .test_dashpay()
        .settle_unconfirmed_public_request(&alice.id(), &bob.id(), true)
        .await
        .unwrap();

    assert_eq!(settled, None);
    assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());
    managed(&alice_wallet, ALICE, |managed| {
        assert_eq!(
            managed
                .dashpay()
                .outgoing_request(&bob.id())
                .map(|request| request.account_reference),
            Some(newer)
        );
    })
    .await;
}

#[tokio::test]
async fn should_keep_a_newer_tracked_request_when_an_older_one_is_recorded_as_sent() {
    use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;

    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let manager = manager_on(Arc::new(NoPersistence)).await;
    let wallet = create_holding(&manager, ALICE_PHRASE, &alice).await;
    let xpub = alice_crypto
        .receiving_xpub(&"m/9'/1'/15'/0'".parse::<DerivationPath>().unwrap())
        .await
        .unwrap();
    let older = 7;
    let newer = older + (1 << ACCOUNT_REFERENCE_VERSION_SHIFT);
    let newest = older + (2 << ACCOUNT_REFERENCE_VERSION_SHIFT);
    {
        let iw = wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap()
            .add_sent_contact_request(public_request(&alice, &bob, newer), &iw.persister)
            .unwrap();
    }
    let tracked = |wallet: Arc<PlatformWallet>| async move {
        managed(&wallet, ALICE, |managed| {
            managed
                .dashpay()
                .outgoing_request(&Identifier::from(BOB))
                .map(|request| request.account_reference)
        })
        .await
    };
    let view = wallet.test_dashpay();

    let answered = view
        .record_sent_contact_request(
            &alice.id(),
            &bob.id(),
            public_request(&alice, &bob, older),
            0,
            xpub,
        )
        .await
        .unwrap();
    assert_eq!(answered.account_reference, newer);
    assert_eq!(tracked(Arc::clone(&wallet)).await, Some(newer));

    let answered = view
        .record_sent_contact_request(
            &alice.id(),
            &bob.id(),
            public_request(&alice, &bob, newest),
            0,
            xpub,
        )
        .await
        .unwrap();
    assert_eq!(answered.account_reference, newest);
    assert_eq!(tracked(wallet).await, Some(newest));
}

#[tokio::test]
async fn should_register_no_contact_account_on_a_replacement_from_a_stale_handle() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let manager = manager_on(Arc::new(NoPersistence)).await;
    let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
    let wallet_id = first.wallet_id();
    let stale = first.test_dashpay();
    manager.remove_wallet(&wallet_id).await.unwrap();
    let again = create_holding(&manager, ALICE_PHRASE, &alice).await;
    assert_eq!(again.wallet_id(), wallet_id);
    let xpub = alice_crypto
        .receiving_xpub(&"m/9'/1'/15'/0'".parse::<DerivationPath>().unwrap())
        .await
        .unwrap();
    let registered = |wallet: Arc<PlatformWallet>| async move {
        let iw = wallet.identity();
        let wm = iw.core.wallet_manager.read().await;
        wm.info(&wallet.wallet_id())
            .core_wallet
            .accounts
            .dashpay_receival_accounts
            .contains_key(&DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: ALICE,
                friend_identity_id: BOB,
            })
    };

    let refused = stale
        .register_contact_account(&alice.id(), &bob.id(), 0, xpub)
        .await;
    assert_matches!(refused, Err(PlatformWalletError::WalletNotFound(_)));
    assert!(!registered(Arc::clone(&again)).await);

    again
        .test_dashpay()
        .register_contact_account(&alice.id(), &bob.id(), 0, xpub)
        .await
        .unwrap();
    assert!(registered(again).await);
}

#[tokio::test]
async fn should_report_a_paid_private_request_pending_once_its_wallet_is_replaced() {
    let (alice, bob) = participants();
    let alice_signer = signer(ALICE_PHRASE, &alice);
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let persistence = RecordingPersistence::for_scan();
    let manager = manager_on(Arc::clone(&persistence)).await;
    #[cfg(feature = "shielded")]
    let _store = {
        let dir = tempfile::tempdir().unwrap();
        manager
            .configure_shielded(dir.path().join("tree.sqlite"))
            .await
            .unwrap();
        dir
    };
    let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
    let wallet_id = first.wallet_id();
    let replacing = |_entry: BinaryData, started: PaymentStarted| {
        let (manager, alice) = (&manager, &alice);
        async move {
            started.mark();
            manager.remove_wallet(&wallet_id).await.unwrap();
            let again = create_holding(manager, ALICE_PHRASE, alice).await;
            assert_eq!(again.wallet_id(), wallet_id);
            Ok(waited_at(ResponseMetadata {
                time_ms: BLOCK_TIME_MS,
                ..Default::default()
            }))
        }
    };
    let sent = first
        .test_dashpay()
        .send_private(&alice, &bob, &alice_signer, &alice_crypto, replacing)
        .await;
    assert_matches!(
            source_of(&sent),
            Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                if *recipient == bob.id());
    let pending = sent.as_ref().unwrap_err();
    assert_eq!(
        pending.payment_delivery(),
        crate::PaymentDelivery::MaybeSent
    );
    assert!(!pending.is_retryable());
}

#[tokio::test]
async fn should_return_the_recorded_request_when_its_receiving_account_is_not_registered() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let signed = Arc::new(AtomicUsize::new(0));
    let alice_signer = CountingSigner {
        inner: signer(ALICE_PHRASE, &alice),
        signed: Arc::clone(&signed),
    };
    let persistence = RecordingPersistence::for_scan();
    let (_manager, alice_wallet, transition, reference) = unconfirmed_public_request_on(
        Arc::clone(&persistence),
        &alice,
        &bob,
        &alice_signer,
        &alice_crypto,
    )
    .await;
    let view = alice_wallet.test_dashpay();
    let signatures = signed.load(Ordering::SeqCst);
    let broadcasts = broadcasts_of(&alice_wallet, &transition).await;

    expect_sent_request(
        &alice_wallet,
        &alice,
        &bob,
        reference,
        Some(sent_request_document(&alice, &bob, reference)),
    )
    .await;
    persistence.accounts_fail.store(true, Ordering::SeqCst);
    let retried = view
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await
        .unwrap();
    assert_eq!(retried.account_reference, reference);
    assert_eq!(signed.load(Ordering::SeqCst), signatures);
    assert_eq!(broadcasts_of(&alice_wallet, &transition).await, broadcasts);
    assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());
    let iw = alice_wallet.identity();
    let wm = iw.core.wallet_manager.read().await;
    assert!(!wm
        .info(&alice_wallet.wallet_id())
        .core_wallet
        .accounts
        .dashpay_receival_accounts
        .contains_key(&DashpayAccountKey {
            index: ChildIndex::ZERO,
            user_identity_id: ALICE,
            friend_identity_id: BOB,
        }));
}

#[tokio::test]
async fn should_not_broadcast_a_held_request_again_while_its_wallet_is_being_removed() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, alice_wallet, transition, reference) =
        unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
    expect_sent_request(&alice_wallet, &alice, &bob, reference, None).await;
    let view = alice_wallet.test_dashpay();
    let sent_once = broadcasts_of(&alice_wallet, &transition).await;

    let removal = alice_wallet.generation().teardown_guard().await;
    let (alice_id, bob_id) = (alice.id(), bob.id());
    let mut settling = Box::pin(view.settle_unconfirmed_public_request(&alice_id, &bob_id, true));
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut settling)
            .await
            .is_err()
    );
    assert_eq!(broadcasts_of(&alice_wallet, &transition).await, sent_once);

    drop(removal);
    settling.await.unwrap();
    assert!(broadcasts_of(&alice_wallet, &transition).await > sent_once);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_not_broadcast_a_held_request_again_once_a_hold_being_raised_stands() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, alice_wallet, transition, reference) =
        unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
    expect_sent_request(&alice_wallet, &alice, &bob, reference, None).await;
    let view = alice_wallet.test_dashpay();
    let persister = alice_wallet.persister().clone();
    persister.private_payments_restored();
    let sent_once = broadcasts_of(&alice_wallet, &transition).await;

    let dispatching = persister.held_request_dispatch().await;
    let mut raising = Box::pin(persister.hold_until_private_payments_restored());
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut raising)
            .await
            .is_err()
    );
    assert!(!persister.private_payments_unrestored());

    let (alice_id, bob_id) = (alice.id(), bob.id());
    let mut settling = Box::pin(view.settle_unconfirmed_public_request(&alice_id, &bob_id, true));
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut settling)
            .await
            .is_err()
    );
    assert_eq!(broadcasts_of(&alice_wallet, &transition).await, sent_once);

    drop(dispatching);
    raising.await;
    assert!(persister.private_payments_unrestored());
    settling.await.unwrap();
    assert_eq!(broadcasts_of(&alice_wallet, &transition).await, sent_once);
}

#[tokio::test]
async fn should_not_answer_an_accept_with_a_replacement_wallets_contact() {
    let (alice, bob) = participants();
    let bob_signer = signer(BOB_PHRASE, &bob);
    let incoming = public_request(&alice, &bob, 3);
    let reciprocated = |wallet: Arc<PlatformWallet>| {
        let (incoming, reply) = (incoming.clone(), public_request(&bob, &alice, 4));
        async move {
            let iw = wallet.identity();
            let mut wm = iw.core.wallet_manager.write().await;
            let managed = wm
                .info_mut(&wallet.wallet_id())
                .identity_manager
                .managed_identity_mut(&Identifier::from(BOB))
                .unwrap();
            managed
                .add_incoming_contact_request(incoming, &iw.persister)
                .unwrap();
            managed
                .add_sent_contact_request(reply, &iw.persister)
                .unwrap();
        }
    };
    let (manager, first) = bob_with(&alice, &bob, vec![]).await;
    let wallet_id = first.wallet_id();
    reciprocated(Arc::clone(&first)).await;

    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let mut pausing = HookedCrypto::new(BOB_PHRASE);
    pausing.before_receiving_xpub =
        Some(pause_on_call(2, Arc::clone(&reached), Arc::clone(&release)));

    let view = first.test_dashpay();
    let accept = view.accept_contact_request_with_external_signer(
        &incoming,
        ShieldedAddressChoice::Give,
        &bob_signer,
        &pausing,
    );
    let replace = async {
        reached.notified().await;
        manager.remove_wallet(&wallet_id).await.unwrap();
        let again = create_holding(&manager, BOB_PHRASE, &bob).await;
        assert_eq!(again.wallet_id(), wallet_id);
        reciprocated(Arc::clone(&again)).await;
        release.notify_one();
        again
    };
    let (accepted, again) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(accept, replace)
    })
    .await
    .unwrap();

    managed(&again, BOB, |managed| {
        assert!(managed
            .dashpay()
            .established_contacts()
            .contains_key(&alice.id()));
    })
    .await;
    let error = accepted.expect_err("the wallet it was started on is gone");
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::WalletNotFound(_)
    );
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
}

#[tokio::test]
async fn should_complete_no_external_account_on_a_replacement_from_a_stale_handle() {
    let (alice, bob) = participants();
    let manager = manager_on(RecordingPersistence::for_scan()).await;
    let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
    let wallet_id = first.wallet_id();
    let stale = first.test_dashpay();
    manager.remove_wallet(&wallet_id).await.unwrap();
    let again = create_holding(&manager, ALICE_PHRASE, &alice).await;
    assert_eq!(again.wallet_id(), wallet_id);

    let shared = [0x55u8; 32];
    let mut incoming = public_request(&bob, &alice, 0);
    incoming.encrypted_account_label = Some(platform_encryption::encrypt_account_label(
        &shared,
        &[0x11u8; 16],
        "Main wallet",
    ));
    let payload = incoming.encrypted_public_key.clone();
    {
        let iw = again.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let managed = wm
            .info_mut(&wallet_id)
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap();
        managed
            .add_sent_contact_request(public_request(&alice, &bob, 0), &iw.persister)
            .unwrap();
        managed
            .add_incoming_contact_request(incoming, &iw.persister)
            .unwrap();
    }
    let completed = |wallet: Arc<PlatformWallet>| async move {
        managed(&wallet, ALICE, |managed| {
            let contact = managed
                .dashpay()
                .established_contacts()
                .get(&Identifier::from(BOB))
                .unwrap();
            (
                contact.external_account_reference,
                contact.contact_account_label.clone(),
            )
        })
        .await
    };

    stale
        .note_external_account_registered(&alice.id(), &bob.id(), &payload)
        .await;
    stale
        .store_contact_account_label(&alice.id(), &bob.id(), &shared)
        .await;
    assert_eq!(completed(Arc::clone(&again)).await, (None, None));
    let refused = stale
        .register_external_contact_account(
            &alice.id(),
            &bob,
            &payload,
            zeroize::Zeroizing::new(shared),
        )
        .await;
    assert_matches!(
        refused,
        Err(RegisterExternalError::Transient(
            PlatformWalletError::WalletNotFound(_)
        ))
    );

    let live = again.test_dashpay();
    live.note_external_account_registered(&alice.id(), &bob.id(), &payload)
        .await;
    live.store_contact_account_label(&alice.id(), &bob.id(), &shared)
        .await;
    assert_eq!(
        completed(again).await,
        (Some(0), Some("Main wallet".to_string()))
    );
}

#[tokio::test]
async fn should_break_no_channel_on_a_replacement_from_a_stale_handle() {
    let (alice, bob) = participants();
    let manager = manager_on(RecordingPersistence::for_scan()).await;
    let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
    let wallet_id = first.wallet_id();
    let stale = first.test_dashpay();
    manager.remove_wallet(&wallet_id).await.unwrap();
    let again = create_holding(&manager, ALICE_PHRASE, &alice).await;
    assert_eq!(again.wallet_id(), wallet_id);

    {
        let iw = again.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let managed = wm
            .info_mut(&wallet_id)
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap();
        managed
            .add_sent_contact_request(public_request(&alice, &bob, 0), &iw.persister)
            .unwrap();
        managed
            .add_incoming_contact_request(public_request(&bob, &alice, 0), &iw.persister)
            .unwrap();
    }
    let broken = |wallet: Arc<PlatformWallet>| async move {
        managed(&wallet, ALICE, |managed| {
            managed
                .dashpay()
                .established_contacts()
                .get(&Identifier::from(BOB))
                .unwrap()
                .payment_channel_broken
        })
        .await
    };

    stale
        .mark_contact_channel_broken(&alice.id(), &bob.id())
        .await;
    assert!(!broken(Arc::clone(&again)).await);

    again
        .test_dashpay()
        .mark_contact_channel_broken(&alice.id(), &bob.id())
        .await;
    assert!(broken(again).await);
}

#[tokio::test]
async fn should_leave_a_replacement_s_unconfirmed_public_request_to_it() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let manager = manager_on(Arc::new(NoPersistence)).await;
    #[cfg(feature = "shielded")]
    let _store = {
        let dir = tempfile::tempdir().unwrap();
        manager
            .configure_shielded(dir.path().join("tree.sqlite"))
            .await
            .unwrap();
        dir
    };
    let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
    let wallet_id = first.wallet_id();
    let stale = first.test_dashpay();
    manager.remove_wallet(&wallet_id).await.unwrap();
    let again = create_holding(&manager, ALICE_PHRASE, &alice).await;
    assert_eq!(again.wallet_id(), wallet_id);
    expect_dashpay_nonce(&again, &alice, 3).await;
    let sent = again
        .test_dashpay()
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    assert_matches!(&sent, Err(PlatformWalletError::Sdk(error))
            if error.is_state_transition_result_unconfirmed());
    let (transition, reference) = unconfirmed_to(&again, ALICE, &bob).await.unwrap();

    expect_sent_request(
        &again,
        &alice,
        &bob,
        reference,
        Some(sent_request_document(&alice, &bob, reference)),
    )
    .await;
    stale
        .settle_unconfirmed_public_request(&alice.id(), &bob.id(), true)
        .await
        .unwrap();
    assert_eq!(
        unconfirmed_to(&again, ALICE, &bob).await,
        Some((transition, reference))
    );
    managed(&again, ALICE, |managed| {
        assert!(managed.dashpay().outgoing_request(&bob.id()).is_none());
    })
    .await;
    let claimed = stale
        .claim_public_pair(&alice.id(), &bob.id(), &OlderRequestAskedFor::First, false)
        .await;
    assert!(
        matches!(
            claimed,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_))
        ),
        "{:?}",
        claimed.err()
    );

    again
        .test_dashpay()
        .settle_unconfirmed_public_request(&alice.id(), &bob.id(), true)
        .await
        .unwrap();
    assert!(unconfirmed_to(&again, ALICE, &bob).await.is_none());
}

#[tokio::test]
async fn should_adopt_a_request_already_on_platform_instead_of_sending_another() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let signed = Arc::new(AtomicUsize::new(0));
    let alice_signer = CountingSigner {
        inner: signer(ALICE_PHRASE, &alice),
        signed: Arc::clone(&signed),
    };
    let reference = {
        let (_manager, earlier) = alice_with(&alice, &bob).await;
        expect_dashpay_nonce(&earlier, &alice, 3).await;
        let _ = earlier
            .test_dashpay()
            .send_public(&alice, &bob, &alice_signer, &alice_crypto)
            .await;
        unconfirmed_to(&earlier, ALICE, &bob).await.unwrap().1
    };

    let (_manager, restarted) = alice_with(&alice, &bob).await;
    expect_dashpay_nonce(&restarted, &alice, 4).await;
    expect_sent_request(
        &restarted,
        &alice,
        &bob,
        reference,
        Some(sent_request_document(&alice, &bob, reference)),
    )
    .await;
    let signatures = signed.load(Ordering::SeqCst);
    let adopted = restarted
        .test_dashpay()
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await
        .unwrap();
    assert_eq!(adopted.account_reference, reference);
    assert_eq!(signed.load(Ordering::SeqCst), signatures);
    assert!(unconfirmed_to(&restarted, ALICE, &bob).await.is_none());
    managed(&restarted, ALICE, |managed| {
        assert_eq!(
            managed
                .dashpay()
                .outgoing_request(&bob.id())
                .map(|request| request.account_reference),
            Some(reference)
        );
    })
    .await;
}

impl PublicPairClaim {
    #[track_caller]
    fn claimed(self) -> ContactClaim {
        match self {
            Self::Claimed(claim) => claim,
            Self::AlreadySent(sent) => panic!("sent before: {sent:?}"),
        }
    }
}

impl DashPayView<'_> {
    async fn send_public_asking(
        &self,
        from: &Identity,
        to: &Identity,
        intent: ContactRequestIntent,
        signer: &impl Signer<IdentityPublicKey>,
        crypto: &(impl ContactCryptoProvider + Sync),
    ) -> WalletResult<ContactRequestOutcome> {
        self.send_public_with_evidence(from, to, intent, signer, crypto)
            .await
            .map(|sent| sent.value)
    }

    /// A public request with what the send returned beside it: the evidence of its wait.
    async fn send_public_with_evidence(
        &self,
        from: &Identity,
        to: &Identity,
        intent: ContactRequestIntent,
        signer: &impl Signer<IdentityPublicKey>,
        crypto: &(impl ContactCryptoProvider + Sync),
    ) -> WalletResult<Written<ContactRequestOutcome>> {
        self.send_contact_request_with_external_signer(
            &from.id(),
            &to.id(),
            intent,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            signer,
            crypto,
        )
        .await
    }

    async fn send_private_asking<F, Fut>(
        &self,
        from: &Identity,
        to: &Identity,
        intent: ContactRequestIntent,
        signer: &impl Signer<IdentityPublicKey>,
        crypto: &(impl ContactCryptoProvider + Sync),
        pay: F,
    ) -> WalletResult<ContactRequestOutcome>
    where
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = WalletResult<WaitResult>> + Send,
    {
        self.send_private_contact_request(
            &from.id(),
            &to.id(),
            intent,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            signer,
            crypto,
            pay,
        )
        .await
        .map(|sent| sent.value)
    }
}

/// Another install with the same phrase sent the request, and this one never read it. Its account
/// reference is of a later version than a first request would have, so only the read of everything
/// the identity sent finds it.
#[tokio::test]
async fn should_answer_a_first_request_with_the_public_one_another_device_sent() {
    use dash_sdk::drive::query::{WhereClause, WhereOperator};

    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let signed = Arc::new(AtomicUsize::new(0));
    let alice_signer = CountingSigner {
        inner: signer(ALICE_PHRASE, &alice),
        signed: Arc::clone(&signed),
    };
    let reference = 7 | (2 << 28);
    let paid = Arc::new(Mutex::new(Vec::new()));
    for privately in [false, true] {
        let (_manager, wallet) = alice_with(&alice, &bob).await;
        expect_sent_requests(
            &wallet,
            &alice,
            vec![sent_request_document(&alice, &bob, reference)],
        )
        .await;
        // The second call reads again from ten minutes before the one it knows
        let mut later = sent_requests_query(&alice);
        later.where_clauses.push(WhereClause {
            field: "$createdAt".to_string(),
            operator: WhereOperator::GreaterThan,
            value: Value::U64(BLOCK_TIME_MS - 600_000),
        });
        (*wallet.identity().core.sdk)
            .clone()
            .mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(later, Some(Documents::new()))
            .await
            .unwrap();
        let view = wallet.test_dashpay();
        let first = ContactRequestIntent::First;
        // Read by the first call, which says that it adopted it from Platform, and tracked for
        // the second, which holds no step
        for evidence in [adopted_request_evidence(), WriteEvidence::none()] {
            let answer = if privately {
                view.send_private_contact_request(
                    &alice.id(),
                    &bob.id(),
                    first,
                    ShieldedAddressChoice::Give,
                    None,
                    AutoAcceptProofSource::None,
                    &alice_signer,
                    &alice_crypto,
                    keep_entry(&paid),
                )
                .await
            } else {
                view.send_public_with_evidence(&alice, &bob, first, &alice_signer, &alice_crypto)
                    .await
            }
            .unwrap();
            assert_matches!(&answer.value, ContactRequestOutcome::AlreadySent(sent)
                if sent.account_reference == reference, "privately: {privately}");
            assert_eq!(answer.evidence, evidence, "privately: {privately}");
        }
    }
    assert_eq!(signed.load(Ordering::SeqCst), 0, "nothing is signed");
    assert!(paid.lock().unwrap().is_empty(), "nothing is paid");
}

/// What the identity sent cannot be read: a first request is not sent on a guess.
#[tokio::test]
async fn should_send_no_first_request_where_the_sent_ones_cannot_be_read() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let signed = Arc::new(AtomicUsize::new(0));
    let alice_signer = CountingSigner {
        inner: signer(ALICE_PHRASE, &alice),
        signed: Arc::clone(&signed),
    };
    let (_manager, wallet) = alice_with(&alice, &bob).await;
    expect_dashpay_nonce(&wallet, &alice, 3).await;
    forget_sent_requests(&wallet, &alice).await;
    let view = wallet.test_dashpay();
    let first = ContactRequestIntent::First;
    let paid = Arc::new(Mutex::new(Vec::new()));
    let refused = [
        view.send_public_asking(&alice, &bob, first, &alice_signer, &alice_crypto)
            .await,
        view.send_private_asking(
            &alice,
            &bob,
            first,
            &alice_signer,
            &alice_crypto,
            keep_entry(&paid),
        )
        .await,
    ];
    for refused in refused {
        let error = refused.expect_err("the sent requests cannot be read");
        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
    }
    assert_eq!(signed.load(Ordering::SeqCst), 0);
    assert!(paid.lock().unwrap().is_empty());
    assert!(unconfirmed_to(&wallet, ALICE, &bob).await.is_none());
    assert!(!pending_to(&wallet, ALICE, &bob).await);
}

/// A private request is paid once however often a first one is asked for, and again only where the
/// call says so.
#[tokio::test]
async fn should_pay_for_another_private_request_only_when_asked_again() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, wallet) = alice_with(&alice, &bob).await;
    let view = wallet.test_dashpay();
    let kept = Arc::new(Mutex::new(Vec::new()));
    let sent = view
        .send_private_asking(
            &alice,
            &bob,
            ContactRequestIntent::First,
            &alice_signer,
            &alice_crypto,
            append_entry(&wallet, 0, vec![], &kept),
        )
        .await
        .unwrap();
    let ContactRequestOutcome::Sent {
        request: sent,
        missing_shielded_address: Some(NO_ADDRESS),
    } = sent
    else {
        panic!("nothing was sent before: {sent:?}");
    };

    let repeated = view
        .send_private_asking(
            &alice,
            &bob,
            ContactRequestIntent::First,
            &alice_signer,
            &alice_crypto,
            no_payment,
        )
        .await
        .unwrap();
    assert_eq!(repeated, ContactRequestOutcome::AlreadySent(sent.clone()));
    // Sent privately, so a first public request has nothing to publish either
    let publicly = view
        .send_public_asking(
            &alice,
            &bob,
            ContactRequestIntent::First,
            &alice_signer,
            &alice_crypto,
        )
        .await
        .unwrap();
    assert_eq!(publicly, ContactRequestOutcome::AlreadySent(sent));

    let paid = Arc::new(Mutex::new(Vec::new()));
    let again = view
        .send_private_asking(
            &alice,
            &bob,
            ContactRequestIntent::Again,
            &alice_signer,
            &alice_crypto,
            keep_entry(&paid),
        )
        .await;
    assert_matches!(
        source_of(&again),
        Err(PlatformWalletError::PrivateContactRequestPending(_)),
        "paid, and not read back in this test"
    );
    assert_eq!(paid.lock().unwrap().len(), 1);

    // The later one may land: neither kind of a first request is answered with the older one
    let first = ContactRequestIntent::First;
    let refused = [
        view.send_public_asking(&alice, &bob, first, &alice_signer, &alice_crypto)
            .await,
        view.send_private_asking(
            &alice,
            &bob,
            first,
            &alice_signer,
            &alice_crypto,
            no_payment,
        )
        .await,
    ];
    for refused in refused {
        assert_matches!(
            source_of(&refused),
            Err(PlatformWalletError::PrivateContactRequestPending(recipient)) if *recipient == bob.id()
        );
    }
    assert_eq!(paid.lock().unwrap().len(), 1);
}

/// Two calls overlap: the one that waited finds what the other sent, whichever intent it has. A
/// repeat asked for after that one was known is another request.
#[tokio::test]
async fn should_answer_a_waiting_call_with_the_request_sent_meanwhile() {
    let (alice, bob) = participants();
    let (_manager, wallet) = alice_with(&alice, &bob).await;
    let view = wallet.test_dashpay();
    let (alice_id, bob_id) = (alice.id(), bob.id());
    let asked_for = async |intent| {
        view.older_request_asked_for(&alice_id, &bob_id, intent)
            .await
            .unwrap()
    };
    let waiting = [
        asked_for(ContactRequestIntent::First).await,
        asked_for(ContactRequestIntent::Again).await,
        OlderRequestAskedFor::Reply,
    ];
    let request = ContactRequest::new(
        alice.id(),
        bob.id(),
        ENCRYPTION_KEY_ID,
        DECRYPTION_KEY_ID,
        7,
        vec![7; 96],
        100,
        BLOCK_TIME_MS,
    );
    track_sent(&wallet, request.clone()).await;
    for waiting in waiting {
        let claim = view
            .claim_public_pair(&alice.id(), &bob.id(), &waiting, false)
            .await;
        assert!(
            matches!(&claim, Ok(PublicPairClaim::AlreadySent(sent)) if *sent == request),
            "{waiting:?}: {:?}",
            claim.err()
        );
    }
    let another = asked_for(ContactRequestIntent::Again).await;
    let claim = view
        .claim_public_pair(&alice.id(), &bob.id(), &another, false)
        .await;
    assert!(
        matches!(claim, Ok(PublicPairClaim::Claimed(_))),
        "{:?}",
        claim.err()
    );
}

/// The request before this one gave the contact a shielded address, and this install has no shielded
/// side yet. A repeat without one would take that address away from the contact, so none is sent. Also
/// where the host did not keep that field of the request it stored.
#[tokio::test]
async fn should_not_replace_a_request_with_an_address_by_one_without() {
    // Kept by the host, read from the document, or in neither
    for (kept, found, privately) in [(true, false), (false, true), (false, false)]
        .into_iter()
        .flat_map(|(kept, found)| [false, true].map(|privately| (kept, found, privately)))
    {
        let (alice, bob) = participants();
        let alice_crypto = crypto_for(ALICE_PHRASE);
        let signed = Arc::new(AtomicUsize::new(0));
        let alice_signer = CountingSigner {
            inner: signer(ALICE_PHRASE, &alice),
            signed: Arc::clone(&signed),
        };
        let (_manager, wallet) = alice_with(&alice, &bob).await;
        expect_dashpay_nonce(&wallet, &alice, 3).await;
        let reference = {
            let path = "m/9'/1'/15'/0'".parse::<DerivationPath>().unwrap();
            alice_crypto
                .account_reference(&path, &[7; COMPACT_XPUB_LEN], 0, 0)
                .await
                .unwrap()
        };
        let mut request = ContactRequest::new(
            alice.id(),
            bob.id(),
            ENCRYPTION_KEY_ID,
            DECRYPTION_KEY_ID,
            reference,
            vec![7; 96],
            100,
            BLOCK_TIME_MS,
        );
        if !kept && !found {
            expect_sent_request(&wallet, &alice, &bob, reference, None).await;
        }
        if kept {
            request.encrypted_shielded_address = Some(vec![9; 64]);
        }
        if found {
            let mut document = sent_request_document(&alice, &bob, reference);
            let Document::V0(fields) = &mut document;
            fields.properties.insert(
                "encryptedShieldedAddress".to_string(),
                Value::Bytes(vec![9; 64]),
            );
            expect_sent_request(&wallet, &alice, &bob, reference, Some(document)).await;
        }
        {
            let iw = wallet.identity();
            let mut wm = iw.core.wallet_manager.write().await;
            wm.info_mut(&wallet.wallet_id())
                .identity_manager
                .managed_identity_mut(&alice.id())
                .unwrap()
                .add_sent_contact_request(request, &iw.persister)
                .unwrap();
        }
        let (view, again) = (wallet.test_dashpay(), ContactRequestIntent::Again);
        let refused = if privately {
            view.send_private_asking(
                &alice,
                &bob,
                again,
                &alice_signer,
                &alice_crypto,
                no_payment,
            )
            .await
        } else {
            view.send_public_asking(&alice, &bob, again, &alice_signer, &alice_crypto)
                .await
        };
        if kept || found {
            assert_matches!(
                source_of(&refused),
                Err(PlatformWalletError::ShieldedNotBound)
            );
        } else {
            assert_matches!(source_of(&refused), Err(PlatformWalletError::Sdk(_)));
        }
        assert_eq!(
            refused.unwrap_err().payment_delivery(),
            crate::PaymentDelivery::NotSent
        );
        assert_eq!(signed.load(Ordering::SeqCst), 0);
    }
}

/// A request the wallet starts to track while a call prepares its own, as a sync does. The call sends
/// none beside it, though its account reference would follow the one read.
#[tokio::test]
async fn should_send_nothing_after_a_request_read_while_one_was_prepared() {
    for privately in [false, true] {
        let (alice, bob) = participants();
        let (_manager, wallet) = alice_with(&alice, &bob).await;
        expect_dashpay_nonce(&wallet, &alice, 3).await;
        let request = ContactRequest::new(
            alice.id(),
            bob.id(),
            ENCRYPTION_KEY_ID,
            DECRYPTION_KEY_ID,
            7,
            vec![7; 96],
            100,
            BLOCK_TIME_MS,
        );
        let tracks = TracksOnSigning {
            inner: signer(ALICE_PHRASE, &alice),
            wallet: Arc::clone(&wallet),
            request: request.clone(),
        };
        let crypto = crypto_for(ALICE_PHRASE);
        let view = wallet.test_dashpay();
        let first = ContactRequestIntent::First;
        let answer = if privately {
            view.send_private_asking(&alice, &bob, first, &tracks, &crypto, no_payment)
                .await
        } else {
            view.send_public_asking(&alice, &bob, first, &tracks, &crypto)
                .await
        };
        assert_matches!(&answer, Ok(ContactRequestOutcome::AlreadySent(sent)) if *sent == request,
            "privately: {privately}");
        assert!(unconfirmed_to(&wallet, ALICE, &bob).await.is_none());
        assert!(!pending_to(&wallet, ALICE, &bob).await);
    }
}

/// A request whose outcome is open is not passed over: neither intent is told of an older one.
#[tokio::test]
async fn should_not_say_already_sent_while_a_later_request_may_land() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, wallet, _, _) =
        unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
    let earlier = ContactRequest::new(
        alice.id(),
        bob.id(),
        ENCRYPTION_KEY_ID,
        DECRYPTION_KEY_ID,
        7,
        vec![7; 96],
        100,
        BLOCK_TIME_MS,
    );
    track_sent(&wallet, earlier).await;
    let view = wallet.test_dashpay();
    for intent in [ContactRequestIntent::First, ContactRequestIntent::Again] {
        let refused = view
            .send_public_asking(&alice, &bob, intent, &alice_signer, &alice_crypto)
            .await;
        assert_matches!(
            source_of(&refused),
            Err(PlatformWalletError::PublicContactRequestUnconfirmed(_)),
            "{intent:?}"
        );
        let refused = view
            .send_private_asking(
                &alice,
                &bob,
                intent,
                &alice_signer,
                &alice_crypto,
                no_payment,
            )
            .await;
        assert_matches!(
            source_of(&refused),
            Err(PlatformWalletError::PublicContactRequestUnconfirmed(_)),
            "{intent:?}"
        );
    }
}

/// So it is while the later one is being sent, before anything is known of its outcome.
#[tokio::test]
async fn should_not_say_already_sent_while_another_send_runs() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, wallet) = alice_with(&alice, &bob).await;
    let earlier = ContactRequest::new(
        alice.id(),
        bob.id(),
        ENCRYPTION_KEY_ID,
        DECRYPTION_KEY_ID,
        7,
        vec![7; 96],
        100,
        BLOCK_TIME_MS,
    );
    track_sent(&wallet, earlier.clone()).await;
    let view = wallet.test_dashpay();
    let first = ContactRequestIntent::First;
    let again = view
        .older_request_asked_for(&alice.id(), &bob.id(), ContactRequestIntent::Again)
        .await
        .unwrap();
    let running = view
        .claim_public_pair(&alice.id(), &bob.id(), &again, false)
        .await
        .unwrap()
        .claimed();
    let refused = [
        view.send_public_asking(&alice, &bob, first, &alice_signer, &alice_crypto)
            .await,
        view.send_private_asking(
            &alice,
            &bob,
            first,
            &alice_signer,
            &alice_crypto,
            no_payment,
        )
        .await,
    ];
    for refused in refused {
        assert_matches!(
            source_of(&refused),
            Err(PlatformWalletError::PublicContactRequestUnconfirmed(_))
        );
        assert_eq!(
            refused.unwrap_err().payment_delivery(),
            crate::PaymentDelivery::NotSent
        );
    }
    running.release().await;
    let answer = view
        .send_public_asking(&alice, &bob, first, &alice_signer, &alice_crypto)
        .await;
    assert_matches!(answer, Ok(ContactRequestOutcome::AlreadySent(sent)) if sent == earlier);
}

/// The user's choice, not a gap: the request goes out without an address and says that this is what was
/// asked for. It may then take the place of a public request that gave the contact one, which a request
/// without one may not for any other reason.
#[tokio::test]
async fn should_leave_the_address_out_of_a_request_when_the_user_wants_none() {
    let (alice, bob) = participants();
    let (alice_id, bob_id) = (alice.id(), bob.id());
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let (_manager, wallet) = alice_with(&alice, &bob).await;
    let view = wallet.test_dashpay();
    let mut earlier = ContactRequest::new(
        alice_id,
        bob_id,
        ENCRYPTION_KEY_ID,
        DECRYPTION_KEY_ID,
        7,
        vec![7; 96],
        100,
        BLOCK_TIME_MS,
    );
    earlier.encrypted_shielded_address = Some(vec![9; 64]);
    track_sent(&wallet, earlier).await;
    let again = view
        .older_request_asked_for(&alice_id, &bob_id, ContactRequestIntent::Again)
        .await
        .unwrap();
    let address_for =
        |choice| view.shielded_address_for((&alice_id, &bob_id), 7, &again, choice, &alice_crypto);

    assert_matches!(
        address_for(ShieldedAddressChoice::Give).await.err(),
        Some(PlatformWalletError::ShieldedNotBound)
    );
    assert_eq!(
        address_for(ShieldedAddressChoice::LeaveOut)
            .await
            .unwrap()
            .err(),
        Some(MissingShieldedAddress::NotWanted)
    );

    // Not even where the wallet has one to give
    let _given = give_every_contact([0x55; 43]);
    assert!(address_for(ShieldedAddressChoice::Give)
        .await
        .unwrap()
        .is_ok());
    assert_eq!(
        address_for(ShieldedAddressChoice::LeaveOut)
            .await
            .unwrap()
            .err(),
        Some(MissingShieldedAddress::NotWanted)
    );
}

/// The whole of a private send and of its reply, from wallets that have an address to give: neither
/// request carries it, and both results say that this was asked for.
#[tokio::test]
async fn should_send_and_accept_privately_without_an_address_that_is_not_wanted() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let _given = give_every_contact([0x55; 43]);
    let (_alice_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    let sent = alice_wallet
        .test_dashpay()
        .send_private_contact_request(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::LeaveOut,
            None,
            AutoAcceptProofSource::None,
            &alice_signer,
            &alice_crypto,
            append_entry(&alice_wallet, 0, vec![], &kept),
        )
        .await
        .unwrap()
        .value;
    assert_matches!(
        sent,
        ContactRequestOutcome::Sent {
            missing_shielded_address: Some(MissingShieldedAddress::NotWanted),
            ..
        }
    );

    let entry = kept.lock().unwrap().remove(0).to_vec();
    let (_bob_manager, bob_wallet) = bob_with(&alice, &bob, vec![entry]).await;
    let bob_view = bob_wallet.test_dashpay();
    bob_view.scan_four(&bob_crypto).await;
    let received = managed(&bob_wallet, BOB, |managed| {
        managed.dashpay().incoming_request(&alice.id()).cloned()
    })
    .await
    .unwrap();
    let reply = Arc::new(Mutex::new(Vec::new()));
    let accepted = bob_view
        .accept_contact_request_replying_in_kind(
            &received,
            ShieldedAddressChoice::LeaveOut,
            &bob_signer,
            &bob_crypto,
            append_entry(&bob_wallet, 1, vec![], &reply),
        )
        .await
        .unwrap()
        .value;
    assert_eq!(
        accepted.missing_shielded_address,
        Some(MissingShieldedAddress::NotWanted)
    );
    assert_eq!(
        accepted.contact.contact_shielded_address, None,
        "the request that came carries none"
    );
}

/// A request that answers the call by now is not one that the call would replace: the call goes on to
/// find it, and is not refused for the address it carries.
#[tokio::test]
async fn should_guard_the_address_only_of_the_request_it_would_replace() {
    let (alice, bob) = participants();
    let (_manager, wallet) = alice_with(&alice, &bob).await;
    let view = wallet.test_dashpay();
    let again = ContactRequestIntent::Again;
    let (alice_id, bob_id) = (alice.id(), bob.id());
    let before = view
        .older_request_asked_for(&alice_id, &bob_id, again)
        .await
        .unwrap();
    let mut request = ContactRequest::new(
        alice_id,
        bob_id,
        ENCRYPTION_KEY_ID,
        DECRYPTION_KEY_ID,
        7,
        vec![7; 96],
        100,
        BLOCK_TIME_MS,
    );
    request.encrypted_shielded_address = Some(vec![9; 64]);
    track_sent(&wallet, request).await;
    for answered in [before, OlderRequestAskedFor::First] {
        view.refuse_dropping_the_shielded_address(&alice_id, &bob_id, &answered)
            .await
            .unwrap();
    }
    let replaces = view
        .older_request_asked_for(&alice_id, &bob_id, again)
        .await
        .unwrap();
    let refused = view
        .refuse_dropping_the_shielded_address(&alice_id, &bob_id, &replaces)
        .await;
    assert_matches!(refused, Err(PlatformWalletError::ShieldedNotBound));
}

/// The wallet knew of the public request already when another one was asked for: that it was
/// delivered is no news, so the private one is sent.
#[tokio::test]
async fn should_send_a_private_request_again_beside_a_delivered_public_one_it_knew() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, wallet, _, reference) =
        unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
    let known = ContactRequest::new(
        alice.id(),
        bob.id(),
        ENCRYPTION_KEY_ID,
        DECRYPTION_KEY_ID,
        reference,
        vec![7; 96],
        100,
        BLOCK_TIME_MS,
    );
    track_sent(&wallet, known).await;
    expect_sent_request(
        &wallet,
        &alice,
        &bob,
        reference,
        Some(sent_request_document(&alice, &bob, reference)),
    )
    .await;
    let paid = Arc::new(Mutex::new(Vec::new()));
    let sent = wallet
        .test_dashpay()
        .send_private_asking(
            &alice,
            &bob,
            ContactRequestIntent::Again,
            &alice_signer,
            &alice_crypto,
            keep_entry(&paid),
        )
        .await;
    assert_matches!(
        source_of(&sent),
        Err(PlatformWalletError::PrivateContactRequestPending(_)),
        "paid, and not read back in this test"
    );
    assert_eq!(paid.lock().unwrap().len(), 1);
}

/// From a scanned code the recipient is known only after a lookup. A request sent to them during it is
/// the answer.
#[tokio::test]
async fn should_go_by_what_was_sent_before_the_recipient_was_looked_up() {
    let (alice, bob) = participants();
    let (_manager, wallet) = alice_with(&alice, &bob).await;
    let view = wallet.test_dashpay();
    let again = ContactRequestIntent::Again;
    let before = view
        .older_requests_before(&alice.id(), again)
        .await
        .unwrap();
    let request = ContactRequest::new(
        alice.id(),
        bob.id(),
        ENCRYPTION_KEY_ID,
        DECRYPTION_KEY_ID,
        7,
        vec![7; 96],
        100,
        BLOCK_TIME_MS,
    );
    track_sent(&wallet, request.clone()).await;
    assert!(before.asked_for(&bob.id()).is_answered_by(&request));
    let after = view
        .older_requests_before(&alice.id(), again)
        .await
        .unwrap();
    assert!(!after.asked_for(&bob.id()).is_answered_by(&request));
}

/// Another call sends its request while this one looks up whose code was scanned. That request is what
/// the user asked for: nothing is signed or sent for a second one, whichever intent they had.
#[tokio::test]
async fn should_send_nothing_from_a_code_after_a_request_sent_during_its_lookup() {
    use crate::wallet::identity::network::dpns_marketplace::domain_by_normalized_label_query;

    let (alice, bob) = participants();
    let dpns = Arc::new(
        dpp::system_data_contracts::load_system_data_contract(
            dpp::data_contracts::SystemDataContract::DPNS,
            classical(),
        )
        .unwrap(),
    );
    let name_of_bob = Document::V0(DocumentV0 {
        id: identifier(0xD0),
        owner_id: bob.id(),
        properties: BTreeMap::from([(
            "records".to_string(),
            Value::Map(vec![(
                Value::Text("identity".to_string()),
                Value::Identifier(bob.id().to_buffer()),
            )]),
        )]),
        ..Default::default()
    });
    let key = EcdsaSecretKey::from_bytes(&[7; 32]).unwrap();
    let code = encode_dashpay_contact_uri("bob", &encode_auto_accept_key_blob(&key, u32::MAX));
    let request = ContactRequest::new(
        alice.id(),
        bob.id(),
        ENCRYPTION_KEY_ID,
        DECRYPTION_KEY_ID,
        7,
        vec![7; 96],
        100,
        BLOCK_TIME_MS,
    );
    for intent in [ContactRequestIntent::First, ContactRequestIntent::Again] {
        let mut sdk = dashpay_sdk(&[&alice, &bob], vec![], classical(), Some(15)).await;
        sdk.mock()
            .expect_fetch(dpns.id(), Some((*dpns).clone()))
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                domain_by_normalized_label_query(Arc::clone(&dpns), "b0b".to_string()),
                Some(Documents::from_iter([(
                    identifier(0xD0),
                    Some(name_of_bob.clone()),
                )])),
            )
            .await
            .unwrap();
        let (_manager, wallet) =
            wallet_with_sdk(sdk, Arc::new(NoPersistence), ALICE_PHRASE, &alice).await;
        let during_the_lookup = {
            let (wallet, request) = (Arc::clone(&wallet), request.clone());
            move || {
                let iw = wallet.identity();
                let mut wm = iw
                    .core
                    .wallet_manager
                    .try_write()
                    .expect("free in a lookup");
                wm.info_mut(&wallet.wallet_id())
                    .identity_manager
                    .managed_identity_mut(&request.sender_id)
                    .unwrap()
                    .add_sent_contact_request(request.clone(), &iw.persister)
                    .unwrap();
            }
        };
        let looked_up = Arc::new(AtomicUsize::new(0));
        wallet
            .identity()
            .core
            .sdk
            .set_context_provider(RunsOnTheNameLookup {
                dashpay: DashpayContractProvider(Arc::new(
                    dpp::system_data_contracts::load_system_data_contract(
                        dpp::data_contracts::SystemDataContract::Dashpay,
                        classical(),
                    )
                    .unwrap(),
                )),
                dpns: Arc::clone(&dpns),
                looked_up: Arc::clone(&looked_up),
                run: Box::new(during_the_lookup),
            })
            .unwrap();
        let (signer, signed) = counting_signer(ALICE_PHRASE, &alice);
        let answer = wallet
            .test_dashpay()
            .send_contact_request_from_qr(
                &alice.id(),
                &code,
                intent,
                ShieldedAddressChoice::Give,
                &signer,
                &crypto_for(ALICE_PHRASE),
            )
            .await
            .map(|sent| sent.value);
        assert!(looked_up.load(Ordering::SeqCst) > 0, "{answer:?}");
        assert_matches!(&answer, Ok(ContactRequestOutcome::AlreadySent(sent)) if *sent == request,
            "{intent:?}");
        assert_eq!(signed.load(Ordering::SeqCst), 0);
        assert!(unconfirmed_to(&wallet, ALICE, &bob).await.is_none());
    }
}

/// Holds DashPay and DPNS, and runs `run` the first time a name lookup asks for DPNS.
struct RunsOnTheNameLookup {
    dashpay: DashpayContractProvider,
    dpns: Arc<DataContract>,
    looked_up: Arc<AtomicUsize>,
    run: Box<dyn Fn() + Send + Sync>,
}

impl ContextProvider for RunsOnTheNameLookup {
    fn get_data_contract(
        &self,
        id: &Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        if *id != self.dpns.id() {
            return self.dashpay.get_data_contract(id, platform_version);
        }
        if self.looked_up.fetch_add(1, Ordering::SeqCst) == 0 {
            (self.run)();
        }
        Ok(Some(Arc::clone(&self.dpns)))
    }

    fn get_token_configuration(
        &self,
        token_id: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        self.dashpay.get_token_configuration(token_id)
    }

    fn get_quorum_public_key(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        self.dashpay
            .get_quorum_public_key(quorum_type, quorum_hash, core_chain_locked_height)
    }

    fn get_platform_activation_height(&self) -> Result<u32, ContextProviderError> {
        self.dashpay.get_platform_activation_height()
    }
}

async fn track_sent(wallet: &PlatformWallet, request: ContactRequest) {
    let iw = wallet.identity();
    let mut wm = iw.core.wallet_manager.write().await;
    wm.info_mut(&wallet.wallet_id())
        .identity_manager
        .managed_identity_mut(&request.sender_id.clone())
        .unwrap()
        .add_sent_contact_request(request, &iw.persister)
        .unwrap();
}

/// Has the wallet track `request` as sent when it is asked to sign.
struct TracksOnSigning {
    inner: simple_signer::signer::SimpleSigner,
    wallet: Arc<PlatformWallet>,
    request: ContactRequest,
}

impl std::fmt::Debug for TracksOnSigning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TracksOnSigning")
    }
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for TracksOnSigning {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        track_sent(&self.wallet, self.request.clone()).await;
        self.inner.sign(key, data).await
    }
    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.inner.sign_create_witness(key, data).await
    }
    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.inner.can_sign_with(key)
    }
}

#[tokio::test]
async fn should_refuse_a_private_request_and_a_removal_while_a_public_one_is_unconfirmed() {
    let (alice, bob) = participants();
    let alice_signer = signer(ALICE_PHRASE, &alice);
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let persistence = RecordingPersistence::for_scan();
    let manager = manager_on(Arc::clone(&persistence)).await;
    #[cfg(feature = "shielded")]
    let _store = {
        let dir = tempfile::tempdir().unwrap();
        manager
            .configure_shielded(dir.path().join("tree.sqlite"))
            .await
            .unwrap();
        dir
    };
    let alice_wallet = create_holding(&manager, ALICE_PHRASE, &alice).await;
    let contact_xpub = alice_crypto
        .receiving_xpub(&"m/9'/1'/15'/0'".parse::<DerivationPath>().unwrap())
        .await
        .unwrap();
    {
        let iw = alice_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&alice_wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap()
            .hold_unconfirmed_public_request(
                bob.id(),
                StateTransition::Batch(BatchTransition::V0(Default::default())),
                0,
                0,
                contact_xpub,
            );
    }
    let paid = Arc::new(Mutex::new(Vec::new()));
    let sent = alice_wallet
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            keep_entry(&paid),
        )
        .await;
    assert_matches!(source_of(&sent), Err(PlatformWalletError::PublicContactRequestUnconfirmed(recipient))
            if *recipient == bob.id());
    assert!(paid.lock().unwrap().is_empty());
    let blocked = sent.as_ref().unwrap_err();
    assert_eq!(blocked.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert!(!blocked.is_retryable());

    let iw = alice_wallet.identity();
    let mut wm = iw.core.wallet_manager.write().await;
    let removed = wm
        .info_mut(&alice_wallet.wallet_id())
        .identity_manager
        .remove_identity(&alice.id(), &iw.persister);
    assert!(
        matches!(&removed, Err(PlatformWalletError::PublicContactRequestUnconfirmed(recipient))
            if *recipient == bob.id()),
        "{:?}",
        removed.err()
    );
}

fn positions_stored(persistence: &RecordingPersistence, owner: &Identifier) -> usize {
    persistence
        .stored
        .lock()
        .unwrap()
        .iter()
        .filter(|changeset| {
            changeset.contacts.as_ref().is_some_and(|contacts| {
                contacts
                    .private_contact_requests_positions
                    .contains_key(owner)
            })
        })
        .count()
}

#[tokio::test]
async fn should_leave_a_wallet_created_again_alone_from_a_stale_private_send() {
    let (alice, bob) = participants();
    let alice_signer = signer(ALICE_PHRASE, &alice);
    let persistence = RecordingPersistence::for_scan();
    let manager = manager_on(Arc::clone(&persistence)).await;
    #[cfg(feature = "shielded")]
    let _store = {
        let dir = tempfile::tempdir().unwrap();
        manager
            .configure_shielded(dir.path().join("tree.sqlite"))
            .await
            .unwrap();
        dir
    };
    let replace = |first: &Arc<PlatformWallet>| {
        let wallet_id = first.wallet_id();
        let manager = &manager;
        let alice = &alice;
        async move {
            manager.remove_wallet(&wallet_id).await.unwrap();
            let again = create_holding(manager, ALICE_PHRASE, alice).await;
            assert_eq!(again.wallet_id(), wallet_id);
            {
                let iw = again.identity();
                let mut wm = iw.core.wallet_manager.write().await;
                let reserved = wm
                    .info_mut(&wallet_id)
                    .identity_manager
                    .managed_identity_mut(&alice.id())
                    .unwrap()
                    .reserve_private_reply(identity(BOB_PHRASE, BOB).id());
                assert!(reserved.is_some());
            }
            again
        }
    };

    for dropped in [false, true] {
        let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
        let reached = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let mut pausing = HookedCrypto::new(ALICE_PHRASE);
        pausing.before_receiving_xpub =
            Some(pause_on_call(2, Arc::clone(&reached), Arc::clone(&release)));
        let paid = Arc::new(Mutex::new(Vec::new()));
        let view = first.test_dashpay();
        let (alice_id, bob_id) = (alice.id(), bob.id());
        let mut send = Box::pin(view.send_private_contact_request(
            &alice_id,
            &bob_id,
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &alice_signer,
            &pausing,
            keep_entry(&paid),
        ));
        tokio::select! {
            sent = &mut send => panic!("the send ran past its pause: {sent:?}"),
            _ = reached.notified() => {}
        }
        assert!(pending_to(&first, ALICE, &bob).await);
        let again = replace(&first).await;
        let stored = positions_stored(&persistence, &alice.id());
        if dropped {
            drop(send);
        } else {
            release.notify_one();
            let sent = send.await;
            assert_matches!(sent, Err(PlatformWalletError::WalletRemovedBeforeSend(_)));
        }
        tokio::task::yield_now().await;
        assert!(paid.lock().unwrap().is_empty());
        assert!(
            pending_to(&again, ALICE, &bob).await,
            "the replacement's reservation stays ({dropped})"
        );
        assert_eq!(
            positions_stored(&persistence, &alice.id()),
            stored,
            "no marker is stored for the replacement ({dropped})"
        );

        let reserved = view
            .with_managed(&alice.id(), |managed| {
                managed.reserve_private_reply(bob.id())
            })
            .await;
        assert_matches!(reserved, Err(PlatformWalletError::WalletNotFound(_)));
        let claimed = view
            .claim_public_pair(&alice.id(), &bob.id(), &OlderRequestAskedFor::First, false)
            .await;
        assert!(
            matches!(
                claimed,
                Err(PlatformWalletError::WalletRemovedBeforeSend(_))
            ),
            "{:?}",
            claimed.err()
        );
        manager.remove_wallet(&again.wallet_id()).await.unwrap();
    }
}

#[tokio::test]
async fn should_not_let_a_public_request_outlive_its_wallet() {
    use std::task::{Context, Waker};

    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (manager, old) = alice_with(&alice, &bob).await;
    let wallet_id = old.wallet_id();
    let (alice_id, bob_id) = (alice.id(), bob.id());
    {
        let view = old.test_dashpay();
        let mut send = Box::pin(view.send_contact_request_with_external_signer(
            &alice_id,
            &bob_id,
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &alice_signer,
            &alice_crypto,
        ));
        let mut cx = Context::from_waker(Waker::noop());
        let wallet_manager = old.wallet_manager();
        let mut held = wallet_manager.write().await;
        let mut gated = false;
        for _ in 0..200 {
            assert!(send.as_mut().poll(&mut cx).is_pending());
            if tokio::time::timeout(Duration::from_millis(20), old.generation().teardown_guard())
                .await
                .is_err()
            {
                gated = true;
                break;
            }
            let mut next = Box::pin(wallet_manager.write());
            assert!(next.as_mut().poll(&mut cx).is_pending());
            drop(held);
            assert!(send.as_mut().poll(&mut cx).is_pending());
            held = match next.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(guard) => guard,
                std::task::Poll::Pending => panic!("the test's write is next"),
            };
        }
        assert!(gated);
        drop(send);
        drop(held);
    }

    manager.remove_wallet(&wallet_id).await.unwrap();
    let replacement = manager
        .seeded_wallet(Network::Testnet, &seed(ALICE_PHRASE))
        .await;
    assert_eq!(replacement.wallet_id(), wallet_id);
    {
        let iw = replacement.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&wallet_id)
            .identity_manager
            .add_identity(alice.clone(), 0, wallet_id, &iw.persister)
            .unwrap();
    }
    let resumed = old
        .test_dashpay()
        .send_contact_request_with_external_signer(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &signer(ALICE_PHRASE, &alice),
            &alice_crypto,
        )
        .await;
    assert_matches!(
        resumed,
        Err(PlatformWalletError::WalletRemovedBeforeSend(_))
    );
    managed(&replacement, ALICE, |managed| {
        assert!(managed.dashpay().outgoing_request(&bob.id()).is_none());
        assert!(!managed.dashpay().private_reply_pending(&bob.id()));
    })
    .await;
}

#[tokio::test]
async fn should_not_hold_a_removal_while_a_public_request_reads_the_private_store() {
    use std::sync::Arc as StdArc;
    use tokio::sync::Notify;

    let (alice, bob) = participants();
    let (manager, old) = alice_with(&alice, &bob).await;
    let wallet_id = old.wallet_id();
    let called = StdArc::new(Notify::new());
    let release = StdArc::new(Notify::new());
    let send = {
        let wallet = Arc::clone(&old);
        let mut crypto = HookedCrypto::new(ALICE_PHRASE);
        let (called, release) = (StdArc::clone(&called), StdArc::clone(&release));
        crypto.before_scan = Some(Arc::new(move || {
            let (called, release) = (StdArc::clone(&called), StdArc::clone(&release));
            Box::pin(async move {
                called.notify_one();
                release.notified().await;
            })
        }));
        let signer = signer(ALICE_PHRASE, &alice);
        let (alice_id, bob_id) = (alice.id(), bob.id());
        tokio::spawn(async move {
            wallet
                .test_dashpay()
                .send_contact_request_with_external_signer(
                    &alice_id,
                    &bob_id,
                    ContactRequestIntent::First,
                    ShieldedAddressChoice::Give,
                    None,
                    AutoAcceptProofSource::None,
                    &signer,
                    &crypto,
                )
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), called.notified())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), manager.remove_wallet(&wallet_id))
        .await
        .unwrap()
        .unwrap();
    let replacement = manager
        .seeded_wallet(Network::Testnet, &seed(ALICE_PHRASE))
        .await;
    {
        let iw = replacement.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&wallet_id)
            .identity_manager
            .add_identity(alice.clone(), 0, wallet_id, &iw.persister)
            .unwrap();
    }
    release.notify_one();
    let sent = send.await.unwrap();
    assert_matches!(sent, Err(PlatformWalletError::WalletRemovedBeforeSend(_)));
    managed(&replacement, ALICE, |managed| {
        assert!(!managed.dashpay().private_contact_requests_read());
        assert!(!managed.dashpay().public_contact_request_claimed(&bob.id()));
        assert!(managed.dashpay().outgoing_request(&bob.id()).is_none());
    })
    .await;
}

#[tokio::test]
async fn should_not_hold_a_removal_while_a_public_request_is_signed() {
    use std::sync::Arc as StdArc;
    use tokio::sync::Notify;

    #[derive(Debug)]
    struct ParkedSigner {
        inner: simple_signer::signer::SimpleSigner,
        called: StdArc<Notify>,
        release: StdArc<Notify>,
    }
    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for ParkedSigner {
        async fn sign(
            &self,
            key: &IdentityPublicKey,
            data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            self.called.notify_one();
            self.release.notified().await;
            self.inner.sign(key, data).await
        }
        async fn sign_create_witness(
            &self,
            key: &IdentityPublicKey,
            data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            self.inner.sign_create_witness(key, data).await
        }
        fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
            self.inner.can_sign_with(key)
        }
    }

    let (alice, bob) = participants();
    let (manager, alice_wallet) = alice_with(&alice, &bob).await;
    let wallet_id = alice_wallet.wallet_id();
    let mut sdk = (*alice_wallet.identity().core.sdk).clone();
    sdk.mock()
        .expect_fetch(
            (alice.id(), dashpay_contract().unwrap().id()),
            Some(IdentityContractNonceFetcher(3)),
        )
        .await
        .unwrap();
    let called = StdArc::new(Notify::new());
    let release = StdArc::new(Notify::new());
    let send = {
        let wallet = Arc::clone(&alice_wallet);
        let signer = ParkedSigner {
            inner: signer(ALICE_PHRASE, &alice),
            called: StdArc::clone(&called),
            release: StdArc::clone(&release),
        };
        let (alice_id, bob_id) = (alice.id(), bob.id());
        tokio::spawn(async move {
            let crypto = crypto_for(ALICE_PHRASE);
            wallet
                .test_dashpay()
                .send_contact_request_with_external_signer(
                    &alice_id,
                    &bob_id,
                    ContactRequestIntent::First,
                    ShieldedAddressChoice::Give,
                    None,
                    AutoAcceptProofSource::None,
                    &signer,
                    &crypto,
                )
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), called.notified())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), manager.remove_wallet(&wallet_id))
        .await
        .unwrap()
        .unwrap();
    release.notify_one();
    let sent = send.await.unwrap();
    assert_matches!(sent, Err(PlatformWalletError::WalletRemovedBeforeSend(_)));
}

#[tokio::test]
async fn should_release_the_reservation_of_a_send_dropped_before_it_pays() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let view = alice_wallet.test_dashpay();
    let asked = Arc::new(AtomicBool::new(false));
    let stalled = StalledSigner {
        inner: signer(ALICE_PHRASE, &alice),
        asked: Arc::clone(&asked),
    };
    let paid = Arc::new(Mutex::new(Vec::new()));

    let cancelled = tokio::time::timeout(
        Duration::from_millis(200),
        view.send_private_contact_request(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &stalled,
            &alice_crypto,
            keep_entry(&paid),
        ),
    )
    .await;
    assert!(cancelled.is_err());
    assert!(asked.load(Ordering::SeqCst));
    assert!(paid.lock().unwrap().is_empty());
    assert!(!pending_to(&alice_wallet, ALICE, &bob).await);

    let kept = Arc::new(Mutex::new(Vec::new()));
    let next = view
        .send_private_contact_request(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &signer(ALICE_PHRASE, &alice),
            &alice_crypto,
            keep_entry(&kept),
        )
        .await;
    assert_matches!(
        source_of(&next),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    assert_eq!(kept.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn should_settle_a_pending_request_only_once_its_entry_is_recorded() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let view = alice_wallet.test_dashpay();
    let kept = Arc::new(Mutex::new(Vec::new()));
    let sent = view
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            keep_entry(&kept),
        )
        .await;
    assert_matches!(
        source_of(&sent),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    let entry = kept.lock().unwrap().remove(0);
    publish(&alice_wallet, 0, vec![entry.to_vec()]).await;

    set_identity_known(&alice_wallet, &bob, false).await;
    let report = view.scan_four(&alice_crypto).await;
    assert_eq!(report.requests, vec![]);
    assert_eq!(report.unpersisted_identities, vec![alice.id()]);
    managed(&alice_wallet, ALICE, |managed| {
        assert!(managed.dashpay().private_reply_pending(&bob.id()));
        assert!(managed.dashpay().outgoing_request(&bob.id()).is_none());
    })
    .await;

    set_identity_known(&alice_wallet, &bob, true).await;
    let report = view.scan_four(&alice_crypto).await;
    assert_eq!(report.requests.len(), 1, "{:?}", report.requests);
    managed(&alice_wallet, ALICE, |managed| {
        assert!(!managed.dashpay().private_reply_pending(&bob.id()));
        assert_eq!(
            managed.dashpay().outgoing_request(&bob.id()),
            Some(&report.requests[0])
        );
    })
    .await;
}

#[tokio::test]
async fn should_settle_a_pending_request_read_back_after_a_newer_one() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let view = alice_wallet.test_dashpay();
    let kept = Arc::new(Mutex::new(Vec::new()));
    let sent = view
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            keep_entry(&kept),
        )
        .await;
    assert_matches!(
        source_of(&sent),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    let entry = kept.lock().unwrap().remove(0);

    let mut newer = public_request(&alice, &bob, (1 << 28) | 5);
    newer.core_height_created_at = 0;
    {
        let iw = alice_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&alice_wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap()
            .add_sent_contact_request(newer.clone(), &iw.persister)
            .unwrap();
    }
    publish(&alice_wallet, 0, vec![entry.to_vec()]).await;
    view.scan_four(&alice_crypto).await;
    managed(&alice_wallet, ALICE, |managed| {
        assert!(!managed.dashpay().private_reply_pending(&bob.id()));
        assert_eq!(managed.dashpay().outgoing_request(&bob.id()), Some(&newer));
    })
    .await;
}

/// The block the payments of [`send_paid_at_block`] are proved at.
const PAID_AT: u64 = 20;

/// How the sender's identity, which a read checks the paid entry against, fetches in a read of
/// the store after a payment.
#[derive(Clone, Copy)]
enum SenderFetch {
    /// Proved at the payment's block.
    Proved,
    /// Proved only at the block before the payment's, where the entry is appended: the read fails
    /// with the retryable `StaleNode`.
    Stale,
    /// Not answered: the read fails with an error another node would give too.
    Fails,
}

/// How a node answers a read of the store after a payment.
#[derive(Clone, Copy)]
struct ReadBack {
    /// The block it answers the store from.
    store_at: u64,
    /// Whether its store holds the paid entry, appended at [`PAID_AT`].
    holds_entry: bool,
    sender: SenderFetch,
    /// Whether the recipient's identity fetches, for a read that fetches it.
    recipient_fetches: bool,
    /// Whether storing what the read found for the sender fails, so that the read does not
    /// finish and records nothing for the sender.
    sender_store_fails: bool,
}

impl ReadBack {
    /// A store answered from `store_at`, with every identity proved at the payment's block.
    const fn store(store_at: u64, holds_entry: bool) -> Self {
        Self {
            store_at,
            holds_entry,
            sender: SenderFetch::Proved,
            recipient_fetches: true,
            sender_store_fails: false,
        }
    }

    /// The store from the payment's block, holding the entry, with every identity proved.
    const LANDED: Self = Self::store(PAID_AT, true);
}

/// How a node answers the n-th read of the store after a payment, counted from 0.
type StoreAfterPayment = fn(usize) -> ReadBack;

/// Serves DashPay's private contact request store from position 0 as a node answering from block
/// `read.store_at` holds it: with `entry`, appended at [`PAID_AT`], when `read.holds_entry`.
async fn serve_store_after_payment(wallet: &PlatformWallet, entry: Vec<u8>, read: ReadBack) {
    let query = PrivateDocumentEntriesQuery::new(
        dashpay_contract().unwrap().id(),
        PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
        0,
    );
    let entries = if read.holds_entry {
        vec![entry]
    } else {
        vec![]
    };
    let mut page = store_page(0, entries);
    for entry in &mut page.entries {
        entry.block_height = PAID_AT;
    }
    let mut sdk = (*wallet.identity().core.sdk).clone();
    let mut mock = sdk.mock();
    mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query.clone())
        .await;
    mock.expect_fetch(query.clone(), Some(page)).await.unwrap();
    mock.set_response_height_for::<PrivateDocumentEntries, _>(query, read.store_at);
}

/// Answers the identity fetches of a read as `read` says.
async fn answer_identities(
    wallet: &PlatformWallet,
    sender: &Identity,
    recipient: &Identity,
    read: ReadBack,
) {
    let mut sdk = (*wallet.identity().core.sdk).clone();
    let mut mock = sdk.mock();
    for (identity, answered) in [
        (sender, !matches!(read.sender, SenderFetch::Fails)),
        (recipient, read.recipient_fetches),
    ] {
        mock.remove_fetch_expectation::<Identity, _>(identity.id())
            .await;
        if answered {
            mock.expect_fetch(identity.id(), Some(identity.clone()))
                .await
                .unwrap();
        }
    }
    let sender_at = match read.sender {
        SenderFetch::Stale => PAID_AT - 1,
        SenderFetch::Proved | SenderFetch::Fails => PAID_AT,
    };
    mock.set_response_height_for::<Identity, _>(sender.id(), sender_at);
}

/// Alice sends Bob a private request whose payment is proved at block [`PAID_AT`], and the n-th
/// read of the store after it is answered as `store(n)` says. Returns the send's result, whether
/// the pair is still held for it, and how many reads followed the payment.
async fn send_paid_at_block(
    store: StoreAfterPayment,
) -> (WalletResult<ContactRequest>, bool, usize) {
    let (alice, bob, _, alice_signer) = signing_pair();
    let persister = Arc::new(
        RecordingPersister::new()
            .attesting(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART),
    );
    let (_manager, alice_wallet) = wallet_on(
        Arc::clone(&persister),
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        vec![],
    )
    .await;
    (*alice_wallet.identity().core.sdk)
        .clone()
        .mock()
        .set_response_height(PAID_AT);
    let paid: Arc<Mutex<Option<Vec<u8>>>> = Arc::default();
    let reads = Arc::new(AtomicUsize::new(0));
    let mut crypto = HookedCrypto::new(ALICE_PHRASE);
    // A read fetches its pages, scans them, then fetches the identities the entries are checked
    // against: at the scan, this answers the identities of this read and serves the store of
    // the next.
    crypto.before_scan = Some({
        let (wallet, paid, reads, persister) = (
            Arc::clone(&alice_wallet),
            Arc::clone(&paid),
            Arc::clone(&reads),
            Arc::clone(&persister),
        );
        let (alice, bob) = (alice.clone(), bob.clone());
        Arc::new(move || {
            let (wallet, paid, reads, persister) = (
                Arc::clone(&wallet),
                Arc::clone(&paid),
                Arc::clone(&reads),
                Arc::clone(&persister),
            );
            let (alice, bob) = (alice.clone(), bob.clone());
            Box::pin(async move {
                let Some(entry) = paid.lock().unwrap().clone() else {
                    return;
                };
                let read = reads.fetch_add(1, Ordering::SeqCst);
                if store(read).sender_store_fails {
                    persister.fail_next_store(PersistenceErrorKind::Transient);
                }
                answer_identities(&wallet, &alice, &bob, store(read)).await;
                serve_store_after_payment(&wallet, entry, store(read + 1)).await;
            })
        })
    });
    let pay = {
        let (wallet, paid) = (Arc::clone(&alice_wallet), Arc::clone(&paid));
        move |entry: BinaryData, started: PaymentStarted| {
            started.mark();
            async move {
                serve_store_after_payment(&wallet, entry.to_vec(), store(0)).await;
                *paid.lock().unwrap() = Some(entry.to_vec());
                Ok(waited_at(ResponseMetadata {
                    height: PAID_AT,
                    time_ms: BLOCK_TIME_MS,
                    ..Default::default()
                }))
            }
        }
    };
    let sent = alice_wallet
        .test_dashpay()
        .send_private(&alice, &bob, &alice_signer, &crypto, pay)
        .await;
    let held = pending_to(&alice_wallet, ALICE, &bob).await;
    (sent, held, reads.load(Ordering::SeqCst))
}

/// Checks that a send returned the request it paid for, with the pair released, after `reads`
/// reads of the store.
fn assert_read_back(sent: WalletResult<ContactRequest>, held: bool, reads: usize, expected: usize) {
    let sent = sent.expect("a later read records the request");
    assert_eq!(sent.recipient_id, Identifier::from(BOB));
    assert!(sent.came_privately());
    assert!(!held);
    assert_eq!(reads, expected);
}

/// Checks that a send reported its paid request pending to Bob, with the pair held, after
/// `reads` reads of the store.
fn assert_pending(sent: WalletResult<ContactRequest>, held: bool, reads: usize, expected: usize) {
    assert_matches!(
        source_of(&sent),
        Err(PlatformWalletError::PrivateContactRequestPending(recipient))
            if *recipient == Identifier::from(BOB)
    );
    assert!(held);
    assert_eq!(reads, expected);
}

#[tokio::test(start_paused = true)]
async fn should_return_a_paid_private_request_once_a_node_with_its_payment_s_block_reads_it_back() {
    let (sent, held, reads) = send_paid_at_block(|read| match read {
        0 => ReadBack::store(PAID_AT - 1, false),
        _ => ReadBack::LANDED,
    })
    .await;
    assert_read_back(sent, held, reads, 2);
}

#[tokio::test(start_paused = true)]
async fn should_return_a_paid_private_request_read_back_after_a_read_that_did_not_finish() {
    let (sent, held, reads) = send_paid_at_block(|read| match read {
        0 => ReadBack {
            sender_store_fails: true,
            ..ReadBack::LANDED
        },
        _ => ReadBack::LANDED,
    })
    .await;
    assert_read_back(sent, held, reads, 2);
}

#[tokio::test(start_paused = true)]
async fn should_read_a_paid_private_request_back_without_fetching_its_recipient_again() {
    let (sent, held, reads) = send_paid_at_block(|_| ReadBack {
        recipient_fetches: false,
        ..ReadBack::LANDED
    })
    .await;
    assert_read_back(sent, held, reads, 1);
}

/// Alice's private request to Bob, paid for and in the store, not yet read back, with Bob's
/// identity not answered.
async fn paid_request_with_its_recipient_unanswered() -> (
    PlatformWalletManager<NoPersistence>,
    Arc<PlatformWallet>,
    Identity,
    Identity,
    SeedCryptoProvider,
) {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (manager, alice_wallet) = alice_with(&alice, &bob).await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    let sent = alice_wallet
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            keep_entry(&kept),
        )
        .await;
    assert_matches!(
        source_of(&sent),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    let entry = kept.lock().unwrap().remove(0);
    publish(&alice_wallet, 0, vec![entry.to_vec()]).await;
    set_identity_known(&alice_wallet, &bob, false).await;
    (manager, alice_wallet, alice, bob, alice_crypto)
}

#[tokio::test]
async fn should_take_the_recipient_key_of_an_entry_from_the_copy_it_was_sealed_to() {
    let (_manager, alice_wallet, alice, bob, alice_crypto) =
        paid_request_with_its_recipient_unanswered().await;
    let pass = Box::pin(alice_wallet.test_dashpay().scan_private_contacts(
        &alice_crypto,
        4,
        Some(&bob),
    ))
    .await
    .unwrap();
    assert!(pass.report.unpersisted_identities.is_empty());
    assert_eq!(pass.report.requests.len(), 1, "{:?}", pass.report.requests);
    assert_eq!(
        pass.report.requests[0].recipient_key_index,
        DECRYPTION_KEY_ID
    );
    managed(&alice_wallet, ALICE, |managed| {
        assert_eq!(
            managed.dashpay().outgoing_request(&bob.id()),
            Some(&pass.report.requests[0])
        );
        assert!(!managed.dashpay().private_reply_pending(&bob.id()));
    })
    .await;
    assert!(pass.report.read_to_end.contains(&alice.id()));
}

/// A copy of the recipient lacking the key an entry was sealed to, as one from before the key
/// was added, is not taken as Bob not holding it: Bob is fetched as for any sent entry, and while
/// that fails Alice's read is held, not moved past the entry.
#[tokio::test]
async fn should_fetch_the_recipient_of_an_entry_sealed_to_a_key_its_copy_lacks() {
    let (_manager, alice_wallet, alice, bob, alice_crypto) =
        paid_request_with_its_recipient_unanswered().await;
    let view = alice_wallet.test_dashpay();
    let older_copy = without_key(&bob, DECRYPTION_KEY_ID);
    let pass = Box::pin(view.scan_private_contacts(&alice_crypto, 4, Some(&older_copy)))
        .await
        .unwrap();
    assert!(pass.report.requests.is_empty());
    assert_eq!(pass.report.unpersisted_identities, vec![alice.id()]);
    managed(&alice_wallet, ALICE, |managed| {
        assert!(managed.dashpay().outgoing_request(&bob.id()).is_none());
        assert!(managed.dashpay().private_reply_pending(&bob.id()));
        assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
    })
    .await;

    set_identity_known(&alice_wallet, &bob, true).await;
    let pass = Box::pin(view.scan_private_contacts(&alice_crypto, 4, Some(&older_copy)))
        .await
        .unwrap();
    assert_eq!(pass.report.requests.len(), 1, "{:?}", pass.report.requests);
    assert_eq!(
        pass.report.requests[0].recipient_key_index,
        DECRYPTION_KEY_ID
    );
}

#[tokio::test(start_paused = true)]
async fn should_return_a_paid_private_request_read_back_after_a_read_another_node_may_answer() {
    let (sent, held, reads) = send_paid_at_block(|read| match read {
        0 => ReadBack {
            sender: SenderFetch::Stale,
            ..ReadBack::LANDED
        },
        _ => ReadBack::LANDED,
    })
    .await;
    assert_read_back(sent, held, reads, 2);
}

#[tokio::test(start_paused = true)]
async fn should_report_a_paid_private_request_pending_while_every_read_back_is_from_before_its_block(
) {
    let (sent, held, reads) = send_paid_at_block(|_| ReadBack::store(PAID_AT - 1, false)).await;
    assert_pending(sent, held, reads, POST_SEND_READ_BACK_ATTEMPTS);
}

#[tokio::test(start_paused = true)]
async fn should_not_read_back_again_a_store_read_from_the_payment_s_block_without_the_request() {
    let (sent, held, reads) = send_paid_at_block(|_| ReadBack::store(PAID_AT, false)).await;
    assert_pending(sent, held, reads, 1);
}

#[tokio::test(start_paused = true)]
async fn should_not_read_back_again_after_a_read_failing_as_every_node_would() {
    let (sent, held, reads) = send_paid_at_block(|read| match read {
        0 => ReadBack {
            sender: SenderFetch::Fails,
            ..ReadBack::LANDED
        },
        _ => ReadBack::LANDED,
    })
    .await;
    assert_pending(sent, held, reads, 1);
}

#[tokio::test]
async fn should_restore_a_pending_request_paid_for_before_a_restart() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, before) = alice_with(&alice, &bob).await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    before
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            keep_entry(&kept),
        )
        .await
        .unwrap_err();
    let entry = kept.lock().unwrap().remove(0);

    let (_restarted_manager, restarted) = alice_with(&alice, &bob).await;
    let view = restarted.test_dashpay();
    assert!(!pending_to(&restarted, ALICE, &bob).await);
    let restored = view
        .restore_pending_private_contact_requests(std::slice::from_ref(&entry), &alice_crypto)
        .await
        .unwrap();
    assert_eq!(restored, vec![(alice.id(), bob.id())]);
    assert!(pending_to(&restarted, ALICE, &bob).await);

    let paid = Arc::new(Mutex::new(Vec::new()));
    let second = view
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            keep_entry(&paid),
        )
        .await;
    assert_matches!(second, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
            if recipient == bob.id());
    assert!(paid.lock().unwrap().is_empty());
    let public = view
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    assert_matches!(public, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
            if recipient == bob.id());

    publish(&restarted, 0, vec![entry.to_vec()]).await;
    view.scan_four(&alice_crypto).await;
    managed(&restarted, ALICE, |managed| {
        assert!(!managed.dashpay().private_reply_pending(&bob.id()));
        assert!(managed.dashpay().outgoing_request(&bob.id()).is_some());
    })
    .await;
    assert_eq!(
        view.restore_pending_private_contact_requests(&[entry], &alice_crypto)
            .await
            .unwrap(),
        vec![]
    );
}

#[tokio::test]
async fn should_hold_a_send_for_a_request_paid_for_before_a_restart() {
    let (alice, bob) = participants();
    let (alice_id, bob_id) = (alice.id(), bob.id());
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let alice_signer = signer(ALICE_PHRASE, &alice);
    let (_manager, before) = alice_with(&alice, &bob).await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    before
        .test_dashpay()
        .send_private_contact_request(
            &alice_id,
            &bob_id,
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &alice_signer,
            &alice_crypto,
            keep_entry(&kept),
        )
        .await
        .unwrap_err();
    let unconfirmed = vec![kept.lock().unwrap().remove(0)];

    let (_restarted_manager, restarted) = alice_with(&alice, &bob).await;
    let view = restarted.test_dashpay();
    let paid = Arc::new(Mutex::new(Vec::new()));
    let held = view
        .send_private_contact_request(
            &alice_id,
            &bob_id,
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &alice_signer,
            &alice_crypto,
            |entry: BinaryData, started: PaymentStarted| {
                let paid = Arc::clone(&paid);
                let unconfirmed = &unconfirmed;
                let crypto = &alice_crypto;
                async move {
                    if view
                        .hold_for_restored_private_contact_request(
                            unconfirmed,
                            crypto,
                            &alice_id,
                            &bob_id,
                        )
                        .await?
                    {
                        return Err(PlatformWalletError::PrivateContactRequestPending(bob_id));
                    }
                    started.mark();
                    paid.lock().unwrap().push(entry);
                    Ok(waited_at(ResponseMetadata::default()))
                }
            },
        )
        .await;
    assert_matches!(held, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
            if recipient == bob_id);
    assert!(paid.lock().unwrap().is_empty());
    assert!(pending_to(&restarted, ALICE, &bob).await);

    publish(&restarted, 0, vec![unconfirmed[0].to_vec()]).await;
    view.scan_four(&alice_crypto).await;
    assert!(!pending_to(&restarted, ALICE, &bob).await);
}

#[tokio::test]
async fn should_restore_a_rotation_paid_for_before_a_restart() {
    let (alice, bob) = participants();
    let (alice_id, bob_id) = (alice.id(), bob.id());
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let alice_signer = signer(ALICE_PHRASE, &alice);
    let (_manager, before) = alice_with(&alice, &bob).await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    let v0 = before
        .test_dashpay()
        .send_private_contact_request(
            &alice_id,
            &bob_id,
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &alice_signer,
            &alice_crypto,
            append_entry(&before, 0, vec![], &kept),
        )
        .await
        .unwrap()
        .value
        .into_request();
    assert_eq!(account_reference_version(v0.account_reference), 0);
    let v0_entry = kept.lock().unwrap().remove(0);
    let unconfirmed = {
        let kept = Arc::clone(&kept);
        move |entry: BinaryData, started: PaymentStarted| {
            started.mark();
            kept.lock().unwrap().push(entry);
            std::future::ready(Err::<WaitResult, _>(
                PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "private document create",
                    reason: "the proof fetch timed out".to_string(),
                    refusal: None,
                },
            ))
        }
    };
    let rotation = before
        .test_dashpay()
        .send_private_contact_request(
            &alice_id,
            &bob_id,
            ContactRequestIntent::Again,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &alice_signer,
            &alice_crypto,
            unconfirmed,
        )
        .await;
    assert_matches!(
        rotation,
        Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
    );
    let v1_entry = kept.lock().unwrap().remove(0);

    let (_restarted_manager, restarted) = wallet(
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        vec![v0_entry.to_vec()],
    )
    .await;
    let view = restarted.test_dashpay();
    view.scan_four(&alice_crypto).await;
    managed(&restarted, ALICE, |managed| {
        assert_eq!(managed.dashpay().outgoing_request(&bob_id), Some(&v0));
    })
    .await;
    assert_eq!(
        view.restore_pending_private_contact_requests(
            std::slice::from_ref(&v1_entry),
            &alice_crypto
        )
        .await
        .unwrap(),
        vec![(alice_id, bob_id)]
    );
    let retried = view
        .send_private_contact_request(
            &alice_id,
            &bob_id,
            ContactRequestIntent::Again,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &alice_signer,
            &alice_crypto,
            no_payment,
        )
        .await;
    assert_matches!(retried, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
            if recipient == bob_id);

    let (_held_manager, held_wallet) = wallet(
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        vec![v0_entry.to_vec()],
    )
    .await;
    let held_view = held_wallet.test_dashpay();
    held_view.scan_four(&alice_crypto).await;
    let paid = Arc::new(Mutex::new(Vec::new()));
    let unconfirmed_entries = vec![v1_entry.clone()];
    let held = held_view
        .send_private_contact_request(
            &alice_id,
            &bob_id,
            ContactRequestIntent::Again,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &alice_signer,
            &alice_crypto,
            |entry: BinaryData, started: PaymentStarted| {
                let paid = Arc::clone(&paid);
                let unconfirmed_entries = &unconfirmed_entries;
                let crypto = &alice_crypto;
                async move {
                    if held_view
                        .hold_for_restored_private_contact_request(
                            unconfirmed_entries,
                            crypto,
                            &alice_id,
                            &bob_id,
                        )
                        .await?
                    {
                        return Err(PlatformWalletError::PrivateContactRequestPending(bob_id));
                    }
                    started.mark();
                    paid.lock().unwrap().push(entry);
                    Ok(waited_at(ResponseMetadata::default()))
                }
            },
        )
        .await;
    assert_matches!(held, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
            if recipient == bob_id);
    assert!(paid.lock().unwrap().is_empty());

    for wallet in [&restarted, &held_wallet] {
        publish(wallet, 1, vec![v1_entry.to_vec()]).await;
        wallet.test_dashpay().scan_four(&alice_crypto).await;
        managed(wallet, ALICE, |managed| {
            assert!(!managed.dashpay().private_reply_pending(&bob_id));
            let tracked = managed.dashpay().outgoing_request(&bob_id).unwrap();
            assert_eq!(account_reference_version(tracked.account_reference), 1);
        })
        .await;
    }
    assert_eq!(
        view.restore_pending_private_contact_requests(&[v1_entry, v0_entry], &alice_crypto)
            .await
            .unwrap(),
        vec![]
    );
}

async fn publish_chunked(wallet: &PlatformWallet, entries: &[Vec<u8>], chunk_size: usize) {
    let total = entries.len() as u64;
    for (index, chunk) in entries.chunks(chunk_size).enumerate() {
        let start = (index * chunk_size) as u64;
        let mut page = store_page(start, chunk.to_vec());
        page.total_count = total;
        let contract = dashpay_contract().unwrap();
        let query = PrivateDocumentEntriesQuery::new(
            contract.id(),
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            start,
        );
        let mut sdk = (*wallet.identity().core.sdk).clone();
        let mut mock = sdk.mock();
        mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query.clone())
            .await;
        mock.expect_fetch(query, Some(page)).await.unwrap();
    }
}

async fn tracked(
    wallet: &PlatformWallet,
    identity_id: [u8; 32],
    contacts: &[Identifier],
) -> Vec<(Option<ContactRequest>, Option<ContactRequest>)> {
    managed(wallet, identity_id, |managed| {
        contacts
            .iter()
            .map(|contact| {
                (
                    managed.dashpay().outgoing_request(contact).cloned(),
                    managed.dashpay().incoming_request(contact).cloned(),
                )
            })
            .collect()
    })
    .await
}

#[tokio::test]
async fn should_sync_a_store_of_many_pages_in_one_pass() {
    let (alice, bob) = participants();
    let carol = identity(CAROL_PHRASE, CAROL);
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let bob_crypto = crypto_for(BOB_PHRASE);
    let alice_signer = signer(ALICE_PHRASE, &alice);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let everyone = [&alice, &bob, &carol];

    let (_alice_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &everyone, vec![]).await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    for (start, recipient) in [(0, bob.id()), (1, carol.id())] {
        alice_wallet
            .test_dashpay()
            .send_private_contact_request(
                &alice.id(),
                &recipient,
                ContactRequestIntent::First,
                ShieldedAddressChoice::Give,
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                append_entry(&alice_wallet, start, vec![], &kept),
            )
            .await
            .unwrap();
    }
    let to_bob = kept.lock().unwrap()[0].to_vec();
    let (_bob_manager, bob_wallet) = wallet(BOB_PHRASE, &bob, &everyone, vec![to_bob]).await;
    bob_wallet
        .test_dashpay()
        .send_private(
            &bob,
            &alice,
            &bob_signer,
            &bob_crypto,
            append_entry(&bob_wallet, 1, vec![], &kept),
        )
        .await
        .unwrap();
    let entries: Vec<Vec<u8>> = kept
        .lock()
        .unwrap()
        .iter()
        .map(|entry| entry.to_vec())
        .collect();
    assert_eq!(entries.len(), 3);
    let contacts = [bob.id(), carol.id()];

    let (_one_manager, one_page) = wallet(ALICE_PHRASE, &alice, &everyone, entries.clone()).await;
    let one_page_crypto = crypto_for(ALICE_PHRASE);
    let one = one_page
        .test_dashpay()
        .sync_private_contact_requests(&one_page_crypto, 64)
        .await
        .unwrap();
    assert_eq!(one.pages_read, 1);

    let (_many_manager, many_pages) = wallet(ALICE_PHRASE, &alice, &everyone, vec![]).await;
    publish_chunked(&many_pages, &entries, 1).await;
    let many_pages_crypto = crypto_for(ALICE_PHRASE);
    let many = many_pages
        .test_dashpay()
        .sync_private_contact_requests(&many_pages_crypto, 64)
        .await
        .unwrap();
    assert_eq!(many.pages_read, 3);
    assert!(many.complete);
    assert_eq!(many.next_position, 3);
    assert_eq!(many.rejected, vec![]);
    assert_eq!(many.requests.len(), 3, "{:?}", many.requests);
    // A page's received requests are recorded before its sent ones, so
    // the order differs; the requests do not.
    let sorted = |mut requests: Vec<ContactRequest>| {
        requests.sort_by_key(|request| (request.sender_id, request.recipient_id));
        requests
    };
    assert_eq!(sorted(many.requests.clone()), sorted(one.requests.clone()));
    assert_eq!(
        tracked(&many_pages, ALICE, &contacts).await,
        tracked(&one_page, ALICE, &contacts).await
    );
    let derivations = many_pages_crypto
        .scan_key_derivations
        .load(std::sync::atomic::Ordering::SeqCst);
    assert!(
        (1..many.pages_read).contains(&derivations),
        "{derivations} derivations for {} pages",
        many.pages_read
    );
}

async fn alice_to_bob(shielded_address: [u8; 43]) -> (Vec<u8>, ContactRequest) {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let bob_crypto = crypto_for(BOB_PHRASE);
    let (_alice_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    let given = give_every_contact(shielded_address);
    alice_wallet
        .test_dashpay()
        .send_private_contact_request(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &signer(ALICE_PHRASE, &alice),
            &alice_crypto,
            append_entry(&alice_wallet, 0, vec![], &kept),
        )
        .await
        .unwrap();
    drop(given);
    let entry = kept.lock().unwrap().remove(0).to_vec();
    let (_bob_manager, bob_wallet) = bob_with(&alice, &bob, vec![entry.clone()]).await;
    bob_wallet.test_dashpay().scan_four(&bob_crypto).await;
    let received = managed(&bob_wallet, BOB, |managed| {
        managed.dashpay().incoming_request(&alice.id()).cloned()
    })
    .await
    .unwrap();
    (entry, received)
}

#[cfg(feature = "shielded")]
type BoundAlice = (
    PlatformWalletManager<RecordingPersistence>,
    Arc<PlatformWallet>,
    Identity,
    Identity,
    tempfile::TempDir,
    Arc<NetworkShieldedCoordinator>,
);

#[cfg(feature = "shielded")]
async fn alice_bound_at_her_slot() -> BoundAlice {
    alice_and_a_bound_wallet(false).await
}

/// Alice's wallet, bound with her identity, or bound before it had one and with her identity
/// registered since.
#[cfg(feature = "shielded")]
async fn alice_and_a_bound_wallet(registered_after_the_bind: bool) -> BoundAlice {
    let mut alice = identity(ALICE_PHRASE, ALICE);
    let master =
        key_wallet::bip32::ExtendedPrivKey::new_master(Network::Testnet, &seed(ALICE_PHRASE))
            .unwrap();
    let derived = derive_ecdsa_identity_auth_keypair_from_master(
        &master,
        Network::Testnet,
        0,
        MASTER_KEY_INDEX,
    )
    .unwrap();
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

    let persistence = RecordingPersistence::attesting(
        PersistenceCapabilities::SHIELDED_FVK_RESTART
            .union(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART),
    );
    let (manager, alice_wallet) =
        wallet_on(persistence, ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("tree.sqlite");
    let coordinator = Arc::new(NetworkShieldedCoordinator::new(
        Arc::clone(&alice_wallet.identity().core.sdk),
        Network::Testnet,
        db_path.clone(),
        fixtures::open_store(&db_path),
    ));
    if registered_after_the_bind {
        let mut wm = alice_wallet.wallet_manager().write().await;
        wm.info_mut(&alice_wallet.wallet_id())
            .identity_manager
            .remove_identity(&alice.id(), alice_wallet.persister())
            .unwrap();
    }
    alice_wallet
        .bind_shielded(&seed(ALICE_PHRASE), &[0], &coordinator)
        .await
        .unwrap();
    if registered_after_the_bind {
        assert_eq!(alice_wallet.shielded_account_indices().await, [0]);
        let mut wm = alice_wallet.wallet_manager().write().await;
        wm.info_mut(&alice_wallet.wallet_id())
            .identity_manager
            .record_new_identity(
                alice.clone(),
                0,
                alice_wallet.wallet_id(),
                NewIdentityKeyOrigin::unrecorded(),
                "test",
                alice_wallet.persister(),
            );
    }
    (manager, alice_wallet, alice, bob, dir, coordinator)
}

/// The value of `property` in the document `transition` creates.
#[cfg(feature = "shielded")]
fn created_property(transition: &StateTransition, property: &str) -> Option<Value> {
    let StateTransition::Batch(batch) = transition else {
        panic!("a contact request is sent in a batch");
    };
    let Some(BatchedTransitionRef::Document(DocumentTransition::Create(create))) =
        batch.first_transition()
    else {
        panic!("a contact request is created");
    };
    create.data().get(property).cloned()
}

/// An identity registered while the app runs, after the wallet was bound: the public request it
/// sends, and the one it accepts with, carry its shielded address at once, not only after the next
/// start of the app.
#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_carry_the_shielded_address_in_the_session_that_registered_the_identity() {
    for accepts in [false, true] {
        let (_manager, alice_wallet, alice, bob, _dir, _coordinator) =
            alice_and_a_bound_wallet(true).await;
        expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
        let (alice_crypto, alice_signer) = (crypto_for(ALICE_PHRASE), signer(ALICE_PHRASE, &alice));
        let view = alice_wallet.test_dashpay();
        let error = if accepts {
            let request = public_request(&bob, &alice, 0);
            track_incoming(&alice_wallet, &request).await;
            view.accept_contact_request_with_external_signer(
                &request,
                ShieldedAddressChoice::Give,
                &alice_signer,
                &alice_crypto,
            )
            .await
            .unwrap_err()
        } else {
            view.send_public(&alice, &bob, &alice_signer, &alice_crypto)
                .await
                .unwrap_err()
        };
        // The mock answers no broadcast, so the request is sent and stays unconfirmed
        assert_matches!(&error, PlatformWalletError::Sdk(error)
            if error.is_state_transition_result_unconfirmed(), "accepts: {accepts}");

        let (transition, account_reference) =
            unconfirmed_to(&alice_wallet, ALICE, &bob).await.unwrap();
        let field = created_property(&transition, "encryptedShieldedAddress")
            .unwrap_or_else(|| panic!("no shielded address, accepts: {accepts}"))
            .to_binary_bytes()
            .unwrap();
        let path = identity_auth_derivation_path_for_type(
            Network::Testnet,
            KeyDerivationType::ECDSA,
            0,
            ENCRYPTION_KEY_ID,
        )
        .unwrap();
        let shared_key = alice_crypto
            .ecdh_shared_secret(
                &path,
                &identity_public_key(&bob, DECRYPTION_KEY_ID).unwrap(),
            )
            .await
            .unwrap();
        let account = shielded_identity_account_index(0).unwrap();
        assert_eq!(
            platform_encryption::decrypt_shielded_address(&shared_key, &field).unwrap(),
            fixtures::orchard_keys(&seed(ALICE_PHRASE), account)
                .viewing_keys()
                .contact_address(&ALICE, &BOB, u64::from(account_reference))
                .to_raw_address_bytes()
        );
    }
}

/// A signer that, the first time it signs, binds Bob's seed's keys as the keys of Alice's identity
/// shielded account, as a bind with another seed would while the request is signed:
/// after the address is derived and before the request leaves the wallet. Or it does what a bind does
/// that fails meanwhile.
#[cfg(feature = "shielded")]
struct RekeyingSigner {
    inner: simple_signer::signer::SimpleSigner,
    wallet: Arc<PlatformWallet>,
    rekeyed: AtomicBool,
    meanwhile: Meanwhile,
}

#[cfg(feature = "shielded")]
enum Meanwhile {
    Rekeys,
    /// The restore of the private payments failed: the wallet's requests are held back.
    HoldsRequests,
    /// The restore of the stored notes failed: the wallet's accounts are not watched.
    LosesTheWatch(Arc<NetworkShieldedCoordinator>),
}

#[cfg(feature = "shielded")]
impl std::fmt::Debug for RekeyingSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RekeyingSigner").finish_non_exhaustive()
    }
}

#[cfg(feature = "shielded")]
#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for RekeyingSigner {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        let first = !self.rekeyed.swap(true, Ordering::SeqCst);
        if first {
            match &self.meanwhile {
                Meanwhile::Rekeys => {}
                Meanwhile::HoldsRequests => {
                    let persister = self.wallet.persister();
                    persister.hold_until_private_payments_restored().await;
                }
                Meanwhile::LosesTheWatch(coordinator) => {
                    let wallet_id = self.wallet.wallet_id();
                    coordinator.mark_hydrated(wallet_id, false).await;
                }
            }
        }
        if first && matches!(self.meanwhile, Meanwhile::Rekeys) {
            let account = shielded_identity_account_index(0).unwrap();
            let other = fixtures::orchard_keys(&seed(BOB_PHRASE), account).viewing_keys();
            self.wallet
                .shielded()
                .keys
                .write()
                .await
                .as_mut()
                .unwrap()
                .insert(account, other);
        }
        self.inner.sign(key, data).await
    }
    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.inner.sign_create_witness(key, data).await
    }
    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.inner.can_sign_with(key)
    }
}

#[cfg(feature = "shielded")]
fn refused_for_rekeyed_address(error: &PlatformWalletError) -> bool {
    matches!(error.dispatched_source(), PlatformWalletError::InvalidIdentityData(message)
        if message.contains("no longer bound to that key"))
}

/// What a bind of the host's own can change while the host signs is looked at once more when the
/// request is about to leave: a hold on the wallet's requests, and whether the wallet still watches
/// the account whose address the request gives.
#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_not_dispatch_a_public_request_after_a_bind_that_failed_while_signing() {
    for holds in [true, false] {
        let (_manager, alice_wallet, alice, bob, _dir, coordinator) =
            alice_bound_at_her_slot().await;
        expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
        let meanwhile = if holds {
            Meanwhile::HoldsRequests
        } else {
            Meanwhile::LosesTheWatch(coordinator)
        };
        let failing = RekeyingSigner {
            inner: signer(ALICE_PHRASE, &alice),
            wallet: Arc::clone(&alice_wallet),
            rekeyed: AtomicBool::new(false),
            meanwhile,
        };
        let sent = alice_wallet
            .test_dashpay()
            .send_public(&alice, &bob, &failing, &crypto_for(ALICE_PHRASE))
            .await;
        assert!(failing.rekeyed.load(Ordering::SeqCst));
        let refused = match source_of(&sent) {
            Err(PlatformWalletError::PrivateContactPaymentsNotRestored) => holds,
            Err(error) => !holds && refused_for_rekeyed_address(error),
            Ok(_) => false,
        };
        assert!(refused, "holds: {holds}, {sent:?}");
        assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());
        managed(&alice_wallet, ALICE, |managed| {
            assert!(!managed.dashpay().public_contact_request_claimed(&bob.id()));
        })
        .await;
    }
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_refuse_a_public_request_whose_address_keys_were_replaced_while_signing() {
    let (_manager, alice_wallet, alice, bob, _dir, _coordinator) = alice_bound_at_her_slot().await;
    let mut sdk = (*alice_wallet.identity().core.sdk).clone();
    sdk.mock()
        .expect_fetch(
            (alice.id(), dashpay_contract().unwrap().id()),
            Some(IdentityContractNonceFetcher(3)),
        )
        .await
        .unwrap();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let rekeying = RekeyingSigner {
        inner: signer(ALICE_PHRASE, &alice),
        wallet: Arc::clone(&alice_wallet),
        rekeyed: AtomicBool::new(false),
        meanwhile: Meanwhile::Rekeys,
    };

    let sent = alice_wallet
        .test_dashpay()
        .send_contact_request_with_external_signer(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &rekeying,
            &alice_crypto,
        )
        .await;
    assert!(rekeying.rekeyed.load(Ordering::SeqCst));
    assert!(
        sent.as_ref().is_err_and(refused_for_rekeyed_address),
        "{sent:?}"
    );
    managed(&alice_wallet, ALICE, |managed| {
        assert!(managed.dashpay().outgoing_request(&bob.id()).is_none());
        assert!(managed
            .dashpay()
            .unconfirmed_public_request(&bob.id())
            .is_none());
        assert!(!managed.dashpay().public_contact_request_claimed(&bob.id()));
    })
    .await;

    let again = alice_wallet
        .test_dashpay()
        .send_contact_request_with_external_signer(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &signer(ALICE_PHRASE, &alice),
            &alice_crypto,
        )
        .await;
    assert_matches!(&again, Err(PlatformWalletError::Sdk(error))
            if error.is_state_transition_result_unconfirmed());
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_refuse_a_private_request_whose_address_keys_were_replaced_before_paying() {
    let (_manager, alice_wallet, alice, bob, _dir, _coordinator) = alice_bound_at_her_slot().await;
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let rekeying = RekeyingSigner {
        inner: signer(ALICE_PHRASE, &alice),
        wallet: Arc::clone(&alice_wallet),
        rekeyed: AtomicBool::new(false),
        meanwhile: Meanwhile::Rekeys,
    };
    let view = alice_wallet.test_dashpay();

    let paid = Arc::new(Mutex::new(Vec::new()));
    let sent = view
        .send_private_contact_request(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &rekeying,
            &alice_crypto,
            keep_entry(&paid),
        )
        .await;
    assert!(rekeying.rekeyed.load(Ordering::SeqCst));
    assert!(
        sent.as_ref().is_err_and(refused_for_rekeyed_address),
        "{sent:?}"
    );
    assert!(paid.lock().unwrap().is_empty());
    assert!(!pending_to(&alice_wallet, ALICE, &bob).await);

    let kept = Arc::new(Mutex::new(Vec::new()));
    let next = view
        .send_private_contact_request(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &signer(ALICE_PHRASE, &alice),
            &alice_crypto,
            keep_entry(&kept),
        )
        .await;
    assert_matches!(
        source_of(&next),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    assert_eq!(kept.lock().unwrap().len(), 1);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_hold_removal_while_a_private_contact_request_is_paid_for_from_the_pool() {
    use dpp::shielded::builder::OrchardProver;
    use grovedb_commitment_tree::ProvingKey;

    struct NoProver;
    impl OrchardProver for NoProver {
        fn proving_key(&self) -> &ProvingKey {
            panic!("nothing is proved")
        }
    }
    const REACHED: Duration = Duration::from_secs(5);

    let (alice, bob) = participants();
    let persistence = RecordingPersistence::attesting(
        PersistenceCapabilities::SHIELDED_FVK_RESTART
            .union(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART),
    );
    let (manager, alice_wallet) =
        wallet_on(persistence, ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
    let wallet_id = alice_wallet.wallet_id();
    let dir = tempfile::tempdir().unwrap();
    manager
        .configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .unwrap();
    let coordinator = manager.shielded_coordinator().await.unwrap();
    let alice_seed = seed(ALICE_PHRASE);
    alice_wallet
        .bind_shielded(&alice_seed, &[0], &coordinator)
        .await
        .unwrap();
    assert!(coordinator.registered_wallets().await.contains(&wallet_id));
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let alice_signer = signer(ALICE_PHRASE, &alice);
    let (alice_id, bob_id) = (alice.id(), bob.id());

    let store = coordinator.store().write().await;
    let asked = alice_wallet
        .ask_for_private_contact_request(&alice_id, &bob_id, ContactRequestIntent::First)
        .await
        .unwrap();
    let mut send = Box::pin(alice_wallet.send_private_contact_request(
        &coordinator,
        &alice_seed,
        0,
        asked,
        ShieldedAddressChoice::Give,
        None,
        AutoAcceptProofSource::None,
        &alice_signer,
        &alice_crypto,
        NoProver,
    ));
    let deadline = tokio::time::Instant::now() + REACHED;
    while !pending_to(&alice_wallet, ALICE, &bob).await {
        assert!(tokio::time::Instant::now() < deadline);
        if let Ok(sent) = tokio::time::timeout(Duration::from_millis(5), &mut send).await {
            panic!("the send returned before its payment was admitted: {sent:?}");
        }
    }
    assert!(tokio::time::timeout(
        Duration::from_millis(100),
        alice_wallet.generation().teardown_guard(),
    )
    .await
    .is_err());

    let mut bind = Box::pin(futures::future::maybe_done(alice_wallet.bind_shielded(
        &alice_seed,
        &[0],
        &coordinator,
    )));
    let _ = futures::poll!(&mut bind);
    let mut removal = Box::pin(manager.remove_wallet(&wallet_id));
    assert!(futures::poll!(&mut removal).is_pending());
    assert!(futures::poll!(&mut send).is_pending());
    assert!(alice_wallet.core().is_current_generation().await);

    drop(store);
    let (sent, (), removed) = tokio::time::timeout(REACHED, async {
        tokio::join!(&mut send, &mut bind, &mut removal)
    })
    .await
    .unwrap();
    assert!(
        !matches!(
            sent,
            Ok(_)
                | Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                    | PlatformWalletError::ShieldedNotBound)
        ),
        "{sent:?}"
    );
    bind.as_mut().take_output().unwrap().unwrap();
    removed.unwrap();
    assert!(!coordinator.registered_wallets().await.contains(&wallet_id));
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_carry_the_derived_shielded_address_in_a_private_contact_request() {
    let (_alice_manager, alice_wallet, alice, bob, _dir, _coordinator) =
        alice_bound_at_her_slot().await;
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let bob_crypto = crypto_for(BOB_PHRASE);

    let kept = Arc::new(Mutex::new(Vec::new()));
    let sent = alice_wallet
        .test_dashpay()
        .send_private_contact_request(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &signer(ALICE_PHRASE, &alice),
            &alice_crypto,
            append_entry(&alice_wallet, 0, vec![], &kept),
        )
        .await
        .unwrap()
        .value
        .into_request();
    let entry = kept.lock().unwrap().remove(0).to_vec();

    let (_bob_manager, bob_wallet) = bob_with(&alice, &bob, vec![entry]).await;
    bob_wallet.test_dashpay().scan_four(&bob_crypto).await;
    let received = managed(&bob_wallet, BOB, |managed| {
        managed
            .dashpay()
            .private_contact(&alice.id())
            .unwrap()
            .shielded_address
    })
    .await;

    let account = shielded_identity_account_index(0).unwrap();
    let derived = fixtures::orchard_keys(&seed(ALICE_PHRASE), account)
        .viewing_keys()
        .contact_address(
            alice.id().as_bytes(),
            bob.id().as_bytes(),
            u64::from(sent.account_reference),
        )
        .to_raw_address_bytes();
    assert_eq!(received, Some(derived));
}

#[tokio::test]
async fn should_store_the_read_position_after_what_the_entries_held() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let address = [0x55; 43];
    let (entry, _) = alice_to_bob(address).await;
    let persistence = RecordingPersistence::for_scan();
    let (_manager, bob_wallet) = wallet_on(
        Arc::clone(&persistence),
        BOB_PHRASE,
        &bob,
        &[&alice, &bob],
        vec![entry],
    )
    .await;
    bob_wallet.test_dashpay().scan_four(&bob_crypto).await;

    let contacts = persistence.contacts();
    let index_of =
        |found: &dyn Fn(&ContactChangeSet) -> bool| contacts.iter().position(found).unwrap();
    let request = index_of(&|changeset| !changeset.incoming_requests.is_empty());
    let addresses = index_of(&|changeset| {
        changeset
            .private_shielded_addresses
            .get(&(bob.id(), alice.id()))
            == Some(&address)
    });
    let position = index_of(&|changeset| {
        changeset
            .private_contact_requests_positions
            .get(&bob.id())
            .map(|position| position.position)
            == Some(1)
    });
    assert!(
        request < addresses && addresses < position,
        "request {request}, addresses {addresses}, position {position}"
    );
}

#[tokio::test]
async fn should_resume_a_private_sync_from_a_restored_position() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let address = [0x55; 43];
    let (entry, received) = alice_to_bob(address).await;
    let persistence = RecordingPersistence::for_scan();
    let (_manager, restored) =
        wallet_on(persistence, BOB_PHRASE, &bob, &[&alice, &bob], vec![entry]).await;
    {
        let iw = restored.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let managed = wm
            .info_mut(&restored.wallet_id())
            .identity_manager
            .managed_identity_mut(&bob.id())
            .unwrap();
        managed.apply_incoming_contact_request(received.clone());
        let key_fingerprint = managed.private_scan_key_fingerprint();
        managed.apply_private_contact_requests_position(PrivateContactRequestsPosition {
            position: 1,
            key_fingerprint,
            private_payments_unresolved: false,
        });
        managed.apply_private_shielded_address(alice.id(), address);
    }
    let contract = dashpay_contract().unwrap();
    {
        let mut sdk = (*restored.identity().core.sdk).clone();
        sdk.mock()
            .remove_fetch_expectation::<PrivateDocumentEntries, _>(
                PrivateDocumentEntriesQuery::new(
                    contract.id(),
                    PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                    0,
                ),
            )
            .await;
    }
    publish(&restored, 1, vec![]).await;

    let report = restored.test_dashpay().scan_four(&bob_crypto).await;
    assert_eq!(report.pages_read, 1);
    assert!(report.complete);
    assert_eq!(report.next_position, 1);
    managed(&restored, BOB, |managed| {
        assert_eq!(
            managed
                .dashpay()
                .private_contact(&alice.id())
                .unwrap()
                .shielded_address,
            Some(address)
        );
        assert_eq!(
            managed.dashpay().incoming_request(&alice.id()),
            Some(&received)
        );
    })
    .await;
}

#[tokio::test]
async fn should_store_a_rewound_position_when_a_sender_is_unignored() {
    let (alice, bob) = participants();
    let persistence = RecordingPersistence::for_scan();
    let (_manager, bob_wallet) = wallet_on(
        Arc::clone(&persistence),
        BOB_PHRASE,
        &bob,
        &[&alice, &bob],
        vec![],
    )
    .await;
    let view = bob_wallet.test_dashpay();
    {
        let iw = bob_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&bob_wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&bob.id())
            .unwrap()
            .apply_private_contact_requests_position(PrivateContactRequestsPosition {
                position: 7,
                key_fingerprint: [0; 32],
                private_payments_unresolved: false,
            });
    }
    view.ignore_contact_sender(&bob.id(), &alice.id())
        .await
        .unwrap();
    view.unignore_contact_sender(&bob.id(), &alice.id())
        .await
        .unwrap();
    let unignore = persistence
        .contacts()
        .into_iter()
        .find(|changeset| changeset.unignored.contains(&(bob.id(), alice.id())))
        .unwrap();
    assert_eq!(
        unignore
            .private_contact_requests_positions
            .iter()
            .map(|(owner, position)| (*owner, position.position))
            .collect::<Vec<_>>(),
        vec![(bob.id(), 0)]
    );
}

#[tokio::test]
async fn should_read_the_store_from_its_start_for_a_backend_without_the_capability() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let persistence = RecordingPersistence::attesting(PersistenceCapabilities::NONE);
    let (_manager, bob_wallet) = wallet_on(
        Arc::clone(&persistence),
        BOB_PHRASE,
        &bob,
        &[&alice, &bob],
        vec![entry],
    )
    .await;
    let view = bob_wallet.test_dashpay();
    view.scan_four(&bob_crypto).await;
    view.ignore_contact_sender(&bob.id(), &alice.id())
        .await
        .unwrap();
    view.unignore_contact_sender(&bob.id(), &alice.id())
        .await
        .unwrap();
    assert!(persistence.contacts().iter().all(|changeset| {
        changeset.private_contact_requests_positions.is_empty()
            && changeset.private_shielded_addresses.is_empty()
            && changeset.removed_private_shielded_addresses.is_empty()
    }));

    let mut loaded = ManagedIdentity::new(bob.clone(), 0);
    let key_fingerprint = loaded.private_scan_key_fingerprint();
    loaded.apply_private_contact_requests_position(PrivateContactRequestsPosition {
        position: 5,
        key_fingerprint,
        private_payments_unresolved: false,
    });
    loaded.apply_private_shielded_address(alice.id(), [0x55; 43]);
    let mut start_state = IdentityManagerStartState::default();
    start_state
        .wallet_identities
        .entry(bob_wallet.wallet_id())
        .or_default()
        .insert(0, loaded);
    start_state.forget_private_contact_scan_state();
    let forgotten = &start_state.wallet_identities[&bob_wallet.wallet_id()][&0];
    assert_eq!(forgotten.dashpay().private_contact_requests_position(), 0);
    assert_eq!(
        forgotten.dashpay().private_shielded_address(&alice.id()),
        None
    );
}

#[tokio::test]
async fn should_keep_no_scan_state_for_a_backend_without_atomic_changesets() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let persistence = RecordingPersistence::attesting(
        PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE,
    );
    let (_manager, bob_wallet) = wallet_on(
        Arc::clone(&persistence),
        BOB_PHRASE,
        &bob,
        &[&alice, &bob],
        vec![entry],
    )
    .await;
    let view = bob_wallet.test_dashpay();
    view.scan_four(&bob_crypto).await;
    view.ignore_contact_sender(&bob.id(), &alice.id())
        .await
        .unwrap();
    view.unignore_contact_sender(&bob.id(), &alice.id())
        .await
        .unwrap();
    assert!(persistence.contacts().iter().all(|changeset| {
        changeset.private_contact_requests_positions.is_empty()
            && changeset.private_shielded_addresses.is_empty()
    }));
    let refused = view
        .send_private(&bob, &alice, &bob_signer, &bob_crypto, no_payment)
        .await;
    assert_matches!(
        refused,
        Err(PlatformWalletError::PrivateContactRecoveryUnsupported)
    );

    view.scan_four(&bob_crypto).await;
    assert!(persistence
        .contacts()
        .iter()
        .all(|changeset| changeset.private_contact_requests_positions.is_empty()));
    let mut kept = scan_state_snapshot(&bob_wallet, &bob.id(), false).await;
    kept.capabilities = PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE;
    assert_eq!(
        kept.identities[&0]
            .dashpay()
            .private_contact_requests_position(),
        1
    );
    let manager = PlatformWalletManager::new(
        Arc::new(dashpay_sdk(&[&alice, &bob], vec![], classical(), None).await),
        Arc::new(kept),
        Arc::new(NoopEventHandler),
    );
    manager.load_from_persistor().await.unwrap();
    let reloaded = manager.registered_wallet(&bob_wallet.wallet_id()).await;
    managed(&reloaded, BOB, |managed| {
        assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
    })
    .await;
}

type Hook = Arc<dyn Fn() -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// A provider deriving from a test seed that runs hooks first: before deriving a receiving xpub, as
/// a slow or interactive signer pauses a send's preparation, before scanning pages, and before
/// scanning a single page, as a restoration does.
struct HookedCrypto {
    inner: SeedCryptoProvider,
    before_receiving_xpub: Option<Hook>,
    before_scan: Option<Hook>,
    before_page_scan: Option<Hook>,
    before_contact_info_open: Option<Hook>,
    /// Every `contactInfo` privateData plaintext it was asked to seal, in order.
    sealed: Mutex<Vec<Vec<u8>>>,
    /// Fails to seal a `contactInfo`.
    refuses_contact_info_seal: AtomicBool,
    /// Does not give the keys of the Core accounts kept per contact.
    withholds_contact_accounts: AtomicBool,
    /// Whether it was asked for the private key of a contact code.
    exported: AtomicBool,
}

impl HookedCrypto {
    fn new(phrase: &str) -> Self {
        Self {
            inner: SeedCryptoProvider::from_seed(seed(phrase), Network::Testnet),
            before_receiving_xpub: None,
            before_scan: None,
            before_page_scan: None,
            before_contact_info_open: None,
            sealed: Mutex::default(),
            refuses_contact_info_seal: AtomicBool::new(false),
            withholds_contact_accounts: AtomicBool::new(false),
            exported: AtomicBool::new(false),
        }
    }
}

#[async_trait::async_trait]
impl ContactCryptoProvider for HookedCrypto {
    async fn receiving_xpub(
        &self,
        path: &DerivationPath,
    ) -> WalletResult<key_wallet::bip32::ExtendedPubKey> {
        if let Some(hook) = &self.before_receiving_xpub {
            hook().await;
        }
        // DIP-15 accounts are under m/9'/coin'/15'
        if self.withholds_contact_accounts.load(Ordering::SeqCst)
            && path.to_string().contains("/15'/")
        {
            return Err(PlatformWalletError::WalletLocked);
        }
        self.inner.receiving_xpub(path).await
    }

    async fn ecdh_shared_secret(
        &self,
        path: &DerivationPath,
        peer: &PublicKey,
    ) -> WalletResult<zeroize::Zeroizing<[u8; 32]>> {
        self.inner.ecdh_shared_secret(path, peer).await
    }

    async fn export_auto_accept_private_key(
        &self,
        path: &DerivationPath,
    ) -> WalletResult<EcdsaSecretKey> {
        self.exported.store(true, Ordering::SeqCst);
        self.inner.export_auto_accept_private_key(path).await
    }

    async fn account_reference(
        &self,
        path: &DerivationPath,
        compact_xpub: &[u8],
        account_index: u32,
        version: u32,
    ) -> WalletResult<u32> {
        self.inner
            .account_reference(path, compact_xpub, account_index, version)
            .await
    }

    async fn unmask_account_reference(
        &self,
        path: &DerivationPath,
        compact_xpub: &[u8],
        account_reference: u32,
    ) -> WalletResult<(u32, u32)> {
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
    ) -> WalletResult<super::super::contact_requests::ContactInfoSealed> {
        if self.refuses_contact_info_seal.load(Ordering::SeqCst) {
            return Err(PlatformWalletError::KeyDerivation("seal refused".into()));
        }
        self.sealed
            .lock()
            .expect("sealed")
            .push(private_data_plaintext.to_vec());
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
    ) -> WalletResult<super::super::contact_requests::ContactInfoOpened> {
        if let Some(hook) = &self.before_contact_info_open {
            hook().await;
        }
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
    ) -> WalletResult<PrivateDocumentScan> {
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
    ) -> WalletResult<Vec<PrivateDocumentScan>> {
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
    ) -> WalletResult<BinaryData> {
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

fn pause_on_call(
    call: usize,
    reached: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
) -> Hook {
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

#[tokio::test]
async fn should_let_only_one_channel_send_to_a_pair_at_a_time() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let view = alice_wallet.test_dashpay();
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let mut pausing = HookedCrypto::new(ALICE_PHRASE);
    pausing.before_receiving_xpub =
        Some(pause_on_call(2, Arc::clone(&reached), Arc::clone(&release)));
    let paid = Arc::new(Mutex::new(Vec::new()));

    let (alice_id, bob_id) = (alice.id(), bob.id());
    let public = view.send_contact_request_with_external_signer(
        &alice_id,
        &bob_id,
        ContactRequestIntent::First,
        ShieldedAddressChoice::Give,
        None,
        AutoAcceptProofSource::None,
        &alice_signer,
        &pausing,
    );
    let private = async {
        reached.notified().await;
        let claimed = managed(&alice_wallet, ALICE, |managed| {
            managed.dashpay().public_contact_request_claimed(&bob.id())
        })
        .await;
        let sent = view
            .send_private(
                &alice,
                &bob,
                &alice_signer,
                &alice_crypto,
                keep_entry(&paid),
            )
            .await;
        release.notify_one();
        (claimed, sent)
    };
    let (public, (claimed, private)) = tokio::join!(public, private);
    assert!(claimed);
    assert_matches!(source_of(&private), Err(PlatformWalletError::PublicContactRequestUnconfirmed(recipient))
            if *recipient == bob.id());
    assert!(paid.lock().unwrap().is_empty());
    assert!(
        !matches!(
            &public,
            Err(PlatformWalletError::PrivateContactRequestPending(_)
                | PlatformWalletError::PrivateContactRequestNeedsPrivateReply(_))
        ),
        "the public send goes on to its submission, which this mock refuses: {public:?}"
    );

    assert!(!pending_to(&alice_wallet, ALICE, &bob).await);
    managed(&alice_wallet, ALICE, |managed| {
        assert!(!managed.dashpay().public_contact_request_claimed(&bob.id()));
    })
    .await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    let after = view
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            keep_entry(&kept),
        )
        .await;
    assert_matches!(
        source_of(&after),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    assert_eq!(kept.lock().unwrap().len(), 1);
}

fn without_key(identity: &Identity, key_id: KeyID) -> Identity {
    Identity::V0(IdentityV0 {
        id: identity.id(),
        public_keys: identity
            .public_keys()
            .iter()
            .filter(|(id, _)| **id != key_id)
            .map(|(id, key)| (*id, key.clone()))
            .collect(),
        balance: identity.balance(),
        revision: identity.revision(),
    })
}

#[tokio::test]
async fn should_read_the_store_again_once_an_identity_gains_a_scanning_key() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let stale = without_key(&bob, DECRYPTION_KEY_ID);
    let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &bob], vec![entry]).await;
    let view = bob_wallet.test_dashpay();

    let report = view.scan_four(&bob_crypto).await;
    assert_eq!(report.requests, vec![]);
    assert!(store_read(&bob_wallet, BOB).await);
    managed(&bob_wallet, BOB, |managed| {
        assert_eq!(managed.dashpay().private_contact_requests_position(), 1);
    })
    .await;

    bob_wallet
        .identity()
        .refresh_identity(&bob.id(), None)
        .await
        .unwrap();
    view.reconcile_private_scan_keys().await.unwrap();
    assert!(!store_read(&bob_wallet, BOB).await);
    managed(&bob_wallet, BOB, |managed| {
        assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
    })
    .await;

    let report = view.scan_four(&bob_crypto).await;
    assert_eq!(report.requests.len(), 1, "{:?}", report.requests);
    managed(&bob_wallet, BOB, |managed| {
        assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
    })
    .await;
}

#[tokio::test]
async fn should_read_the_store_with_a_key_another_device_added_before_a_public_request() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let stale = without_key(&bob, DECRYPTION_KEY_ID);
    let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &bob], vec![entry]).await;
    let view = bob_wallet.test_dashpay();
    let report = view.scan_four(&bob_crypto).await;
    assert_eq!(report.requests, vec![]);
    assert!(store_read(&bob_wallet, BOB).await);

    let public = view
        .send_public(&bob, &alice, &bob_signer, &bob_crypto)
        .await;
    assert_matches!(
            public,
            Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                if sender == alice.id());
    managed(&bob_wallet, BOB, |managed| {
        assert!(managed
            .identity
            .public_keys()
            .contains_key(&DECRYPTION_KEY_ID));
        assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
    })
    .await;
}

#[tokio::test]
async fn should_decide_a_public_request_only_with_keys_proved_at_or_above_the_store_read() {
    const H: u64 = 20;
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let stale = without_key(&bob, DECRYPTION_KEY_ID);
    let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &stale], vec![entry]).await;
    let mut sdk = (*bob_wallet.identity().core.sdk).clone();
    sdk.mock()
        .set_response_height(H)
        .set_response_height_of::<Identity>(H - 1);
    let view = bob_wallet.test_dashpay();
    let (bob_id, alice_id) = (bob.id(), alice.id());
    let send = || {
        view.send_contact_request_with_external_signer(
            &bob_id,
            &alice_id,
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &bob_signer,
            &bob_crypto,
        )
    };

    let behind = send().await;
    assert_matches!(
            source_of(&behind),
            Err(PlatformWalletError::Sdk(dash_sdk::Error::StaleNode(
                StaleNodeError::Height {
                    expected_height: H,
                    received_height,
                    ..
                }
            ))) if *received_height == H - 1);
    managed(&bob_wallet, BOB, |managed| {
        assert!(managed.dashpay().private_contact_requests_read());
        assert!(managed.dashpay().incoming_request(&alice.id()).is_none());
        assert!(managed.dashpay().outgoing_request(&alice.id()).is_none());
    })
    .await;

    set_identity_known(&bob_wallet, &bob, true).await;
    sdk.mock().set_response_height_of::<Identity>(H);
    let caught_up = send().await;
    assert_matches!(
            caught_up,
            Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                if sender == alice.id());
    managed(&bob_wallet, BOB, |managed| {
        assert!(managed
            .identity
            .public_keys()
            .contains_key(&DECRYPTION_KEY_ID));
        assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
    })
    .await;
}

#[tokio::test]
async fn should_cover_the_highest_read_of_a_completed_store_page_before_a_public_request() {
    const H: u64 = 20;
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let stale = without_key(&bob, DECRYPTION_KEY_ID);
    let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &stale], vec![]).await;
    let filler = |byte: u8| vec![byte; 589];
    let page = |start: u64, entries: Vec<Vec<u8>>, total: u64| {
        let mut page = store_page(start, entries);
        page.chunk_power = Some(1);
        page.total_count = total;
        page
    };
    let contract = dashpay_contract().unwrap();
    let query = |start| {
        PrivateDocumentEntriesQuery::new(
            contract.id(),
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            start,
        )
    };
    let mut sdk = (*bob_wallet.identity().core.sdk).clone();
    {
        let mut mock = sdk.mock();
        for (start, page) in [
            (0, page(0, vec![filler(0xA0), filler(0xA1)], 4)),
            (2, page(2, vec![filler(0xA2)], 3)),
            (3, page(3, vec![entry], 4)),
            (4, page(4, vec![], 4)),
        ] {
            mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query(start))
                .await;
            mock.expect_fetch(query(start), Some(page)).await.unwrap();
        }
        mock.set_response_height(H - 1)
            .set_response_height_for::<PrivateDocumentEntries, _>(query(3), H)
            .set_response_height_for::<PrivateDocumentEntries, _>(query(4), H);
    }
    let view = bob_wallet.test_dashpay();
    let (bob_id, alice_id) = (bob.id(), alice.id());
    let send = || {
        view.send_contact_request_with_external_signer(
            &bob_id,
            &alice_id,
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &bob_signer,
            &bob_crypto,
        )
    };

    let between = send().await;
    assert_matches!(
            source_of(&between),
            Err(PlatformWalletError::Sdk(dash_sdk::Error::StaleNode(
                StaleNodeError::Height {
                    expected_height: H,
                    received_height,
                    ..
                }
            ))) if *received_height == H - 1);
    managed(&bob_wallet, BOB, |managed| {
        assert_eq!(managed.dashpay().private_store_read_height(), Some(H));
        assert!(managed.dashpay().incoming_request(&alice.id()).is_none());
        assert!(managed.dashpay().outgoing_request(&alice.id()).is_none());
    })
    .await;

    set_identity_known(&bob_wallet, &bob, true).await;
    sdk.mock().set_response_height_of::<Identity>(H);
    let covered = send().await;
    assert_matches!(
            covered,
            Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                if sender == alice.id());
    managed(&bob_wallet, BOB, |managed| {
        assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
    })
    .await;
}

#[tokio::test]
async fn should_not_count_a_rewound_read_from_behind_the_store_already_seen() {
    const H: u64 = 20;
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let stale = without_key(&bob, DECRYPTION_KEY_ID);
    let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &stale], vec![]).await;
    let filler = vec![0xA0; 589];
    let page = |start: u64, entries: Vec<Vec<u8>>, total: u64| {
        let mut page = store_page(start, entries);
        page.total_count = total;
        page
    };
    let contract = dashpay_contract().unwrap();
    let query = |start| {
        PrivateDocumentEntriesQuery::new(
            contract.id(),
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            start,
        )
    };
    let sdk = (*bob_wallet.identity().core.sdk).clone();
    sdk.clone().mock().set_response_height(H);
    let serve = |pages: Vec<(u64, PrivateDocumentEntries, u64)>| {
        let mut sdk = sdk.clone();
        async move {
            let mut mock = sdk.mock();
            for (start, page, height) in pages {
                mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query(start))
                    .await;
                mock.expect_fetch(query(start), Some(page)).await.unwrap();
                mock.set_response_height_for::<PrivateDocumentEntries, _>(query(start), height);
            }
        }
    };
    serve(vec![
        (0, page(0, vec![filler.clone(), entry.clone()], 2), H),
        (2, page(2, vec![], 2), H),
    ])
    .await;
    let view = bob_wallet.test_dashpay();
    view.scan_four(&bob_crypto).await;
    assert!(store_read(&bob_wallet, BOB).await);
    let (bob_id, alice_id) = (bob.id(), alice.id());
    let send = || {
        view.send_contact_request_with_external_signer(
            &bob_id,
            &alice_id,
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &bob_signer,
            &bob_crypto,
        )
    };

    set_identity_known(&bob_wallet, &bob, true).await;
    serve(vec![
        (0, page(0, vec![filler.clone()], 1), H - 1),
        (1, page(1, vec![], 1), H - 1),
    ])
    .await;
    let behind = send().await;
    assert_matches!(
            behind,
            Err(PlatformWalletError::PrivateContactStoreNotRead(identity))
                if identity == bob.id());
    managed(&bob_wallet, BOB, |managed| {
        assert!(!managed.dashpay().private_contact_requests_read());
        assert_eq!(managed.dashpay().private_store_read_height(), Some(H - 1));
        assert!(managed.dashpay().incoming_request(&alice.id()).is_none());
        assert!(managed.dashpay().outgoing_request(&alice.id()).is_none());
    })
    .await;

    serve(vec![(1, page(1, vec![entry], 2), H)]).await;
    let caught_up = send().await;
    assert_matches!(
            caught_up,
            Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                if sender == alice.id());
    managed(&bob_wallet, BOB, |managed| {
        assert!(managed.dashpay().private_contact_requests_read());
        assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
    })
    .await;
}

#[tokio::test]
async fn should_refuse_a_public_request_when_its_sender_identity_does_not_fetch() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let stale = without_key(&bob, DECRYPTION_KEY_ID);
    let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &bob], vec![entry]).await;
    let view = bob_wallet.test_dashpay();
    view.scan_four(&bob_crypto).await;
    set_identity_known(&bob_wallet, &bob, false).await;

    let public = view
        .send_public(&bob, &alice, &bob_signer, &bob_crypto)
        .await;
    let fetch_failed = |error: Option<&PlatformWalletError>| {
        matches!(error, Some(PlatformWalletError::Sdk(error))
            if format!("{error:?}").contains("GetIdentityRequest"))
    };
    assert!(fetch_failed(source_of(&public).err()), "{public:?}");
    let incoming = public_request(&alice, &bob, 3);
    add_incoming(&bob_wallet, BOB, &incoming).await;
    let accepted = view
        .accept_contact_request_with_external_signer(
            &incoming,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
        )
        .await;
    assert!(fetch_failed(source_of(&accepted).err()), "{accepted:?}");
    managed(&bob_wallet, BOB, |managed| {
        assert!(!managed
            .identity
            .public_keys()
            .contains_key(&DECRYPTION_KEY_ID));
        assert!(managed.dashpay().outgoing_request(&alice.id()).is_none());
        assert!(!managed.dashpay().private_reply_pending(&alice.id()));
    })
    .await;
}

#[tokio::test]
async fn should_read_an_entry_landed_since_the_last_read_before_a_public_request() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let (_manager, bob_wallet) = bob_with(&alice, &bob, vec![]).await;
    let view = bob_wallet.test_dashpay();
    view.scan_four(&bob_crypto).await;
    assert!(store_read(&bob_wallet, BOB).await);

    publish(&bob_wallet, 0, vec![entry]).await;
    let public = view
        .send_public(&bob, &alice, &bob_signer, &bob_crypto)
        .await;
    assert_matches!(
            public,
            Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(sender))
                if sender == alice.id());
    managed(&bob_wallet, BOB, |managed| {
        assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
        assert!(managed.dashpay().outgoing_request(&alice.id()).is_none());
    })
    .await;
}

async fn serve_chunks(wallet: &PlatformWallet, total: u64, chunks: &[(u64, u64)]) {
    let contract = dashpay_contract().unwrap();
    let mut sdk = (*wallet.identity().core.sdk).clone();
    let mut mock = sdk.mock();
    for (start, height) in chunks {
        let query = PrivateDocumentEntriesQuery::new(
            contract.id(),
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            *start,
        );
        let mut page = store_page(*start, vec![vec![0xA0 + *start as u8; 589]; 2]);
        page.chunk_power = Some(1);
        page.total_count = total;
        mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query.clone())
            .await;
        mock.expect_fetch(query.clone(), Some(page)).await.unwrap();
        mock.set_response_height_for::<PrivateDocumentEntries, _>(query, *height);
    }
}

#[tokio::test]
async fn should_count_a_rewound_read_by_the_height_of_the_page_reaching_the_end() {
    const H: u64 = 20;
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let stale = without_key(&bob, DECRYPTION_KEY_ID);
    let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &bob], vec![]).await;
    (*bob_wallet.identity().core.sdk)
        .clone()
        .mock()
        .set_response_height(H);
    serve_chunks(&bob_wallet, 6, &[(0, H), (2, H), (4, H)]).await;
    let view = bob_wallet.test_dashpay();
    view.sync_private_contact_requests(&bob_crypto, 16)
        .await
        .unwrap();
    assert!(store_read(&bob_wallet, BOB).await);

    bob_wallet
        .identity()
        .refresh_identity(&bob.id(), None)
        .await
        .unwrap();
    view.reconcile_private_scan_keys().await.unwrap();
    assert!(!store_read(&bob_wallet, BOB).await);

    serve_chunks(&bob_wallet, 6, &[(0, H - 1), (2, H), (4, H - 1)]).await;
    let report = view
        .sync_private_contact_requests(&bob_crypto, 16)
        .await
        .unwrap();
    assert_eq!(report.next_position, 6);
    managed(&bob_wallet, BOB, |managed| {
        assert_eq!(managed.dashpay().private_store_read_height(), Some(H));
        assert!(!managed.dashpay().private_contact_requests_read());
    })
    .await;
    assert!(!report.read_to_end.contains(&bob.id()));
}

#[tokio::test]
async fn should_not_end_a_pass_at_a_later_page_from_a_node_behind() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let (_manager, bob_wallet) = bob_with(&alice, &bob, vec![]).await;
    serve_chunks(&bob_wallet, 6, &[(0, 0)]).await;
    serve_chunks(&bob_wallet, 4, &[(2, 0)]).await;
    let report = bob_wallet
        .test_dashpay()
        .sync_private_contact_requests(&bob_crypto, 2)
        .await
        .unwrap();
    assert_eq!(report.next_position, 4);
    assert!(!report.complete);
    assert!(!store_read(&bob_wallet, BOB).await);
}

#[tokio::test]
async fn should_adopt_a_reply_sealed_under_a_key_another_device_added() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (request, received) = alice_to_bob([0x55; 43]).await;

    let (_other_manager, other) = bob_with(&alice, &bob, vec![request.clone()]).await;
    other.test_dashpay().scan_four(&bob_crypto).await;
    let reply = Arc::new(Mutex::new(Vec::new()));
    let replied = other
        .test_dashpay()
        .accept_private_contact_request(
            &received,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
            keep_entry(&reply),
        )
        .await;
    assert_matches!(
        source_of(&replied),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    let reply = reply.lock().unwrap().remove(0).to_vec();

    let stale = without_key(&bob, ENCRYPTION_KEY_ID);
    let (_manager, bob_wallet) =
        wallet(BOB_PHRASE, &stale, &[&alice, &bob], vec![request, reply]).await;
    let view = bob_wallet.test_dashpay();
    view.scan_four(&bob_crypto).await;
    managed(&bob_wallet, BOB, |managed| {
        assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
        assert!(managed.dashpay().outgoing_request(&alice.id()).is_none());
    })
    .await;

    let adopted = view
        .accept_private_contact_request(
            &received,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
            no_payment,
        )
        .await
        .unwrap()
        .value;
    assert_eq!(adopted.contact.contact_identity_id, alice.id());
    managed(&bob_wallet, BOB, |managed| {
        assert!(managed
            .identity
            .public_keys()
            .contains_key(&ENCRYPTION_KEY_ID));
        assert!(managed.dashpay().outgoing_request(&alice.id()).is_some());
    })
    .await;
}

/// Before a reply through a key exchange is paid for, a private reply of the older type is looked
/// for: one another device sent is tracked, to be adopted, and one still pending refuses another.
#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_find_an_older_reply_before_one_through_a_key_exchange() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (request, received) = alice_to_bob([0x55; 43]).await;
    let (_other_manager, other) = bob_with(&alice, &bob, vec![request.clone()]).await;
    expect_sent_requests(&other, &bob, vec![]).await;
    let view = other.test_dashpay();
    view.reconcile_older_requests(&bob.id(), &alice.id(), &bob_crypto)
        .await
        .expect("no reply yet");
    let reply = Arc::new(Mutex::new(Vec::new()));
    let replied = view
        .accept_private_contact_request(
            &received,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
            keep_entry(&reply),
        )
        .await;
    assert_matches!(
        source_of(&replied),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    assert_matches!(
        view.reconcile_older_requests(&bob.id(), &alice.id(), &bob_crypto)
            .await,
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );

    let reply = reply.lock().unwrap().remove(0).to_vec();
    let (_manager, restored) = bob_with(&alice, &bob, vec![request, reply]).await;
    expect_sent_requests(&restored, &bob, vec![]).await;
    restored
        .test_dashpay()
        .reconcile_older_requests(&bob.id(), &alice.id(), &bob_crypto)
        .await
        .expect("read");
    managed(&restored, BOB, |managed| {
        assert!(managed.dashpay().outgoing_request(&alice.id()).is_some());
    })
    .await;
}

/// The query for every `contactRequest` document `sender` published, on the network of [`wallet`].
fn sent_requests_query(sender: &Identity) -> dash_sdk::platform::DocumentQuery {
    let contract = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::Dashpay,
        classical(),
    )
    .unwrap();
    sent_requests_query_on(Arc::new(contract), sender)
}

fn sent_requests_query_on(
    contract: Arc<DataContract>,
    sender: &Identity,
) -> dash_sdk::platform::DocumentQuery {
    use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};

    let mut query = dash_sdk::platform::DocumentQuery::new(contract, "contactRequest").unwrap();
    query.where_clauses = vec![WhereClause {
        field: "$ownerId".to_string(),
        operator: WhereOperator::Equal,
        value: Value::Identifier(sender.id().to_buffer()),
    }];
    query.order_by_clauses = vec![OrderClause {
        field: "$createdAt".to_string(),
        ascending: true,
    }];
    query.limit = 100;
    query
}

/// Leaves the read of every `contactRequest` document `sender` published without an answer.
async fn forget_sent_requests(wallet: &PlatformWallet, sender: &Identity) {
    (*wallet.identity().core.sdk)
        .clone()
        .mock()
        .remove_fetch_many_expectation::<Identifier, Document, _, Documents>(sent_requests_query(
            sender,
        ))
        .await;
}

/// Serves `sent` as every `contactRequest` document `sender` published.
async fn expect_sent_requests(wallet: &PlatformWallet, sender: &Identity, sent: Vec<Document>) {
    use dpp::document::DocumentV0Getters;

    let documents: Documents = sent
        .into_iter()
        .map(|document| (document.id(), Some(document)))
        .collect();
    forget_sent_requests(wallet, sender).await;
    let mut sdk = (*wallet.identity().core.sdk).clone();
    sdk.mock()
        .expect_fetch_many::<Identifier, Document, _, Documents>(
            sent_requests_query(sender),
            Some(documents),
        )
        .await
        .unwrap();
}

/// The identity sent more public requests than one read takes, all within the ten minutes a read goes
/// back over. The read goes on from where it stopped, to the last of them, instead of starting over.
#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_read_every_public_request_where_one_read_does_not_take_them_all() {
    use dash_sdk::drive::query::{WhereClause, WhereOperator};
    use dpp::document::DocumentV0Getters;

    // Before protocol version 14 a read takes one page, and gives back what it can go on after
    let version = PlatformVersion::get(13).expect("protocol version 13");
    let (_, bob) = participants();
    let (_manager, wallet) = wallet_proved_at(BOB_PHRASE, &bob, &[&bob], version, 13).await;
    let contract = Arc::new(
        dpp::system_data_contracts::load_system_data_contract(
            dpp::data_contracts::SystemDataContract::Dashpay,
            version,
        )
        .unwrap(),
    );
    let sent_at = |nth: u64| 1_800_000_000_000 + nth * 1_000;
    let sent: Vec<Document> = (0..102u64)
        .map(|nth| {
            let mut document = sent_request_document(&bob, &bob, 7);
            let Document::V0(fields) = &mut document;
            let mut contact = [0xEE; 32];
            contact[0] = nth as u8;
            let to = Value::Identifier(contact);
            fields.properties.insert("toUserId".to_string(), to);
            fields.id = identifier(nth as u8);
            fields.created_at = Some(sent_at(nth));
            document
        })
        .collect();
    let query = |after: Option<u64>| {
        let mut query = sent_requests_query_on(Arc::clone(&contract), &bob);
        query.where_clauses.extend(after.map(|after| WhereClause {
            field: "$createdAt".to_string(),
            operator: WhereOperator::GreaterThan,
            value: Value::U64(after),
        }));
        query
    };
    let page = |documents: &[Document]| -> Documents {
        documents
            .iter()
            .map(|document| (document.id(), Some(document.clone())))
            .collect()
    };
    let mut sdk = (*wallet.identity().core.sdk).clone();
    sdk.mock()
        .remove_fetch_many_expectation::<Identifier, Document, _, Documents>(query(None))
        .await;
    // The first page is full, so its last moment is read again: 99 are taken
    for (after, documents) in [
        (None, page(&sent[..100])),
        (Some(sent_at(98)), page(&sent[99..])),
        (Some(sent_at(98) - 600_000), page(&sent[..100])),
    ] {
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(query(after), Some(documents))
            .await
            .unwrap();
    }

    wallet
        .test_dashpay()
        .read_sent_public_requests(&bob.id())
        .await
        .expect("read to the end");
    let tracked = managed(&wallet, BOB, |managed| {
        managed.dashpay().sent_contact_requests().len()
    })
    .await;
    assert_eq!(tracked, 102);
}

/// A wallet restored from its seed accepts a request it answered in public before, and has not read
/// its public requests yet. It looks for that reply before one through a key exchange is paid for,
/// and where it cannot look, it does not go on.
#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_find_a_public_reply_before_one_through_a_key_exchange() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let (request, _) = alice_to_bob([0x55; 43]).await;
    let (_manager, restored) = bob_with(&alice, &bob, vec![request]).await;
    let view = restored.test_dashpay();
    forget_sent_requests(&restored, &bob).await;
    let unread = view
        .reconcile_older_requests(&bob.id(), &alice.id(), &bob_crypto)
        .await
        .expect_err("the public requests cannot be read");
    assert_eq!(unread.payment_delivery(), crate::PaymentDelivery::NotSent);

    expect_sent_requests(
        &restored,
        &bob,
        vec![sent_request_document(&bob, &alice, 7)],
    )
    .await;
    view.reconcile_older_requests(&bob.id(), &alice.id(), &bob_crypto)
        .await
        .expect("read");
    managed(&restored, BOB, |managed| {
        let sent = managed.dashpay().outgoing_request(&alice.id());
        assert_eq!(sent.map(|sent| sent.account_reference), Some(7));
    })
    .await;
}

/// Alice's request came through a key exchange, and both hold the classical keys too. Every way to
/// answer with an older type is refused, with nothing signed or paid: the two stay with key
/// exchanges.
#[tokio::test]
async fn should_refuse_an_older_reply_to_a_request_through_a_key_exchange() {
    let alice = identity_with_key_exchange_keys(ALICE_PHRASE, ALICE);
    let bob = identity_with_key_exchange_keys(BOB_PHRASE, BOB);
    let bob_crypto = crypto_for(BOB_PHRASE);
    let latest = PlatformVersion::latest();
    let (signer, signed) = counting_signer(BOB_PHRASE, &bob);
    let (_manager, wallet) = wallet_proved_at(
        BOB_PHRASE,
        &bob,
        &[&alice, &bob],
        latest,
        latest.protocol_version,
    )
    .await;
    track_through_key_exchange(&wallet, &bob, &alice, &bob).await;
    note_key_exchange_requests_read(&wallet, &bob).await;
    let received = managed(&wallet, BOB, |managed| {
        managed.dashpay().incoming_request(&alice.id()).cloned()
    })
    .await
    .expect("received");
    let view = wallet.test_dashpay();
    let unpaid = |_entry: BinaryData, _started: PaymentStarted| async {
        Err(PlatformWalletError::InvalidIdentityData(
            "an older reply was about to be paid for".to_string(),
        ))
    };

    let in_kind = view
        .accept_contact_request_replying_in_kind(
            &received,
            ShieldedAddressChoice::Give,
            &signer,
            &bob_crypto,
            unpaid,
        )
        .await;
    let privately = view
        .accept_private_contact_request(
            &received,
            ShieldedAddressChoice::Give,
            &signer,
            &bob_crypto,
            unpaid,
        )
        .await;
    let sent = view
        .send_private(&bob, &alice, &signer, &bob_crypto, unpaid)
        .await
        .map(|_| ());
    for refused in [in_kind.map(|_| ()), privately.map(|_| ()), sent] {
        assert_matches!(
            source_of(&refused),
            Err(PlatformWalletError::InvalidParameter(message))
                if message.contains("through a key exchange")
        );
    }
    assert_eq!(signed.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn should_refuse_a_pass_with_another_seed_and_leave_its_position_unmoved() {
    let (alice, bob) = participants();
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let (_manager, bob_wallet) = bob_with(&alice, &bob, vec![entry]).await;
    let view = bob_wallet.test_dashpay();

    let another_seed = crypto_for(ALICE_PHRASE);
    let refused = view.sync_private_contact_requests(&another_seed, 4).await;
    assert_matches!(refused, Err(PlatformWalletError::SeedMismatch { .. }));
    managed(&bob_wallet, BOB, |managed| {
        assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
        assert!(!managed.dashpay().private_contact_requests_read());
        assert!(managed.dashpay().incoming_request(&alice.id()).is_none());
    })
    .await;

    let bob_crypto = crypto_for(BOB_PHRASE);
    view.scan_four(&bob_crypto).await;
    managed(&bob_wallet, BOB, |managed| {
        assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
        assert_eq!(managed.dashpay().private_contact_requests_position(), 1);
    })
    .await;
}

#[tokio::test]
async fn should_not_advance_over_a_key_update_during_a_pass() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let stale = without_key(&bob, DECRYPTION_KEY_ID);
    let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &bob], vec![entry]).await;

    let mut updating = HookedCrypto::new(BOB_PHRASE);
    updating.before_scan = Some({
        let bob_wallet = Arc::clone(&bob_wallet);
        let bob = bob.clone();
        Arc::new(move || {
            let (bob_wallet, bob) = (Arc::clone(&bob_wallet), bob.clone());
            Box::pin(async move {
                let iw = bob_wallet.identity();
                let mut wm = iw.core.wallet_manager.write().await;
                let managed = wm
                    .info_mut(&bob_wallet.wallet_id())
                    .identity_manager
                    .managed_identity_mut(&bob.id())
                    .unwrap();
                managed.identity = bob;
                managed.reconcile_private_scan_keys();
            })
        })
    });
    bob_wallet
        .test_dashpay()
        .sync_private_contact_requests(&updating, 4)
        .await
        .unwrap();
    managed(&bob_wallet, BOB, |managed| {
        assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
        assert!(!managed.dashpay().private_contact_requests_read());
        assert!(managed.dashpay().incoming_request(&alice.id()).is_none());
    })
    .await;

    bob_wallet.test_dashpay().scan_four(&bob_crypto).await;
    managed(&bob_wallet, BOB, |managed| {
        assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
        assert_eq!(managed.dashpay().private_contact_requests_position(), 1);
    })
    .await;
}

#[tokio::test]
async fn should_not_let_a_pass_with_replaced_keys_raise_the_read_height() {
    const H: u64 = 20;
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let stale = without_key(&bob, DECRYPTION_KEY_ID);
    let (_manager, bob_wallet) = wallet(BOB_PHRASE, &stale, &[&alice, &bob], vec![]).await;
    let filler = vec![0xA0; 589];
    let page = |start: u64, entries: Vec<Vec<u8>>, total: u64| {
        let mut page = store_page(start, entries);
        page.total_count = total;
        page
    };
    let contract = dashpay_contract().unwrap();
    let query = |start| {
        PrivateDocumentEntriesQuery::new(
            contract.id(),
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            start,
        )
    };
    let sdk = (*bob_wallet.identity().core.sdk).clone();
    sdk.clone().mock().set_response_height(H);
    let serve = |pages: Vec<(u64, PrivateDocumentEntries, u64)>| {
        let mut sdk = sdk.clone();
        async move {
            let mut mock = sdk.mock();
            for (start, page, height) in pages {
                mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query(start))
                    .await;
                mock.expect_fetch(query(start), Some(page)).await.unwrap();
                mock.set_response_height_for::<PrivateDocumentEntries, _>(query(start), height);
            }
        }
    };
    serve(vec![
        (0, page(0, vec![filler.clone(), entry], 2), H),
        (2, page(2, vec![], 2), H),
    ])
    .await;
    let view = bob_wallet.test_dashpay();
    view.scan_four(&bob_crypto).await;
    assert!(store_read(&bob_wallet, BOB).await);

    let mut updating = HookedCrypto::new(BOB_PHRASE);
    updating.before_scan = Some({
        let bob_wallet = Arc::clone(&bob_wallet);
        let bob = bob.clone();
        Arc::new(move || {
            let (bob_wallet, bob) = (Arc::clone(&bob_wallet), bob.clone());
            Box::pin(async move {
                let iw = bob_wallet.identity();
                let mut wm = iw.core.wallet_manager.write().await;
                let managed = wm
                    .info_mut(&bob_wallet.wallet_id())
                    .identity_manager
                    .managed_identity_mut(&bob.id())
                    .unwrap();
                managed.identity = bob;
                managed.reconcile_private_scan_keys();
            })
        })
    });
    view.sync_private_contact_requests(&updating, 4)
        .await
        .unwrap();
    managed(&bob_wallet, BOB, |managed| {
        assert!(!managed.dashpay().private_contact_requests_read());
        assert_eq!(managed.dashpay().private_store_read_height(), None);
    })
    .await;

    serve(vec![
        (0, page(0, vec![filler], 1), H - 1),
        (1, page(1, vec![], 1), H - 1),
    ])
    .await;
    view.scan_four(&bob_crypto).await;
    managed(&bob_wallet, BOB, |managed| {
        assert_eq!(managed.dashpay().private_store_read_height(), Some(H - 1));
        assert!(!managed.dashpay().private_contact_requests_read());
        assert!(managed.dashpay().incoming_request(&alice.id()).is_none());
    })
    .await;
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_release_a_reply_dropped_while_its_payment_is_resolved() {
    use crate::wallet::platform_wallet::PrivateReplyPayment;

    struct NoProver;
    impl dpp::shielded::builder::OrchardProver for NoProver {
        fn proving_key(&self) -> &grovedb_commitment_tree::ProvingKey {
            panic!("nothing is proved")
        }
    }

    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (entry, received) = alice_to_bob([0x55; 43]).await;
    let (_manager, bob_wallet) = bob_with(&alice, &bob, vec![entry]).await;
    bob_wallet.test_dashpay().scan_four(&bob_crypto).await;

    let dropped = tokio::time::timeout(
        Duration::from_millis(200),
        bob_wallet.accept_contact_request_replying_in_kind(
            &received,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
            std::future::pending::<WalletResult<PrivateReplyPayment<NoProver, Vec<u8>>>>,
        ),
    )
    .await;
    assert!(dropped.is_err());
    assert!(!pending_to(&bob_wallet, BOB, &alice).await);

    let reply = Arc::new(Mutex::new(Vec::new()));
    let retried = bob_wallet
        .test_dashpay()
        .accept_private_contact_request(
            &received,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
            keep_entry(&reply),
        )
        .await;
    assert_matches!(
        source_of(&retried),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    assert_eq!(reply.lock().unwrap().len(), 1);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_keep_a_pair_held_when_an_endpoint_refuses_its_payment() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(tokio::sync::RwLock::new(
        FileBackedShieldedStore::open_path(dir.path().join("tree.sqlite"), 100).unwrap(),
    ));
    let subwallet = SubwalletId::new(alice_wallet.wallet_id(), 0);
    let pay = {
        let store = Arc::clone(&store);
        let (sender, recipient) = (alice.id(), bob.id());
        move |entry: BinaryData, started: PaymentStarted| async move {
            let transition = private_contact_request_payment(entry);
            arm_redrive_before_broadcast(
                &store,
                subwallet,
                Some([0x7A; 32]),
                [7; 32],
                vec![[1; 32]],
                &transition,
                "private document create from shielded pool",
                Some(PaidContactRequest::Private(PrivateContactPayment {
                    sender: sender.to_buffer(),
                    recipient: recipient.to_buffer(),
                    account_reference: started.account_reference().unwrap(),
                })),
                Some(&started),
                0,
            )
            .await?;
            Err::<WaitResult, _>(PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "private document create from shielded pool",
                reason: "the endpoint answered with a consensus verdict".to_string(),
                refusal: None,
            })
        }
    };
    let view = alice_wallet.test_dashpay();
    let sent = view
        .send_private(&alice, &bob, &alice_signer, &alice_crypto, pay)
        .await;
    assert_matches!(
        sent,
        Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
    );
    assert_eq!(
        store
            .read()
            .await
            .private_payment_journal(alice_wallet.wallet_id())
            .unwrap()
            .len(),
        1
    );
    let public = view
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    assert_matches!(
        public,
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    let replacement = view
        .send_private(&alice, &bob, &alice_signer, &alice_crypto, no_payment)
        .await;
    assert_matches!(
        replacement,
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_not_restore_a_payment_discharged_while_the_restore_waited() {
    use std::task::{Context, Waker};

    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("tree.sqlite");
    let coordinator = Arc::new(NetworkShieldedCoordinator::new(
        Arc::clone(&alice_wallet.identity().core.sdk),
        Network::Testnet,
        db_path.clone(),
        fixtures::open_store(&db_path),
    ));
    let subwallet = SubwalletId::new(alice_wallet.wallet_id(), 0);
    let paid = Arc::new(Mutex::new(Vec::new()));
    let pay = {
        let store = Arc::clone(coordinator.store());
        let paid = Arc::clone(&paid);
        let (sender, recipient) = (alice.id(), bob.id());
        move |entry: BinaryData, started: PaymentStarted| async move {
            paid.lock().unwrap().push(entry.clone());
            let transition = private_contact_request_payment(entry);
            arm_redrive_before_broadcast(
                &store,
                subwallet,
                Some([0x7B; 32]),
                [7; 32],
                vec![[1; 32]],
                &transition,
                "private document create from shielded pool",
                Some(PaidContactRequest::Private(PrivateContactPayment {
                    sender: sender.to_buffer(),
                    recipient: recipient.to_buffer(),
                    account_reference: started.account_reference().unwrap(),
                })),
                Some(&started),
                0,
            )
            .await?;
            Err::<WaitResult, _>(PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "private document create from shielded pool",
                reason: "the result wait timed out".to_string(),
                refusal: None,
            })
        }
    };
    let view = alice_wallet.test_dashpay();
    let sent = view
        .send_private(&alice, &bob, &alice_signer, &alice_crypto, pay)
        .await;
    assert_matches!(
        sent,
        Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
    );
    let commitment: [u8; 32] = paid.lock().unwrap()[0].as_slice()[..32].try_into().unwrap();

    let mut cx = Context::from_waker(Waker::noop());
    let held_store = coordinator.store().write().await;
    let mut restore = Box::pin(alice_wallet.restore_private_contact_payments(&coordinator));
    assert!(restore.as_mut().poll(&mut cx).is_pending());
    let mut held_wallet = alice_wallet.wallet_manager().write().await;
    drop(held_store);
    assert!(restore.as_mut().poll(&mut cx).is_pending());
    coordinator
        .store()
        .write()
        .await
        .discharge_private_payment(alice_wallet.wallet_id(), &commitment)
        .unwrap();
    alice_wallet
        .persister()
        .note_discharged_private_entries([commitment]);
    held_wallet
        .info_mut(&alice_wallet.wallet_id())
        .identity_manager
        .managed_identity_mut(&alice.id())
        .unwrap()
        .release_discharged_private_replies(&BTreeSet::from([commitment]));
    drop(held_wallet);
    restore.await.unwrap();
    assert!(!pending_to(&alice_wallet, ALICE, &bob).await);

    let retry = Arc::new(Mutex::new(Vec::new()));
    let retried = view
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            keep_entry(&retry),
        )
        .await;
    assert_matches!(
        source_of(&retried),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    assert_eq!(retry.lock().unwrap().len(), 1);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_not_restore_from_a_redrive_a_payment_discharged_while_the_restore_waited() {
    use std::task::{Context, Waker};

    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let fixture = ExpiryFixture::new().await;
    let entry = fixture.pay_at_anchor().await;
    let commitment: [u8; 32] = entry.as_slice()[..32].try_into().unwrap();
    let wallet = &fixture.wallet;

    let mut cx = Context::from_waker(Waker::noop());
    let held_store = fixture.coordinator.store().write().await;
    let mut restore = Box::pin(
        wallet.restore_pending_private_contact_requests(&fixture.coordinator, &alice_crypto),
    );
    assert!(restore.as_mut().poll(&mut cx).is_pending());
    let mut held_wallet = wallet.wallet_manager().write().await;
    drop(held_store);
    assert!(restore.as_mut().poll(&mut cx).is_pending());
    fixture
        .coordinator
        .store()
        .write()
        .await
        .discharge_private_payment(wallet.wallet_id(), &commitment)
        .unwrap();
    wallet
        .persister()
        .note_discharged_private_entries([commitment]);
    let taken = wallet
        .persister()
        .take_unreleased_discharged_private_entries();
    assert_eq!(taken, BTreeSet::from([commitment]));
    held_wallet
        .info_mut(&wallet.wallet_id())
        .identity_manager
        .managed_identity_mut(&alice.id())
        .unwrap()
        .release_discharged_private_replies(&taken);
    drop(held_wallet);
    let restored = restore.await.unwrap();
    assert!(restored.is_empty(), "{restored:?}");
    assert!(!pending_to(wallet, ALICE, &bob).await);

    let retry = Arc::new(Mutex::new(Vec::new()));
    let retried = fixture.send_again(keep_entry(&retry)).await;
    assert_matches!(
        source_of(&retried),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    assert_eq!(retry.lock().unwrap().len(), 1);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_not_hold_a_pair_for_a_journaled_payment_discharged_since_the_read() {
    let (alice, bob) = participants();
    for discharged in [true, false] {
        let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
        let commitment = [0x5D; 32];
        if discharged {
            alice_wallet
                .persister()
                .note_discharged_private_entries([commitment]);
        }
        let held = alice_wallet
            .test_dashpay()
            .hold_for_journaled_private_payment(&alice.id(), &bob.id(), &[(0, commitment)])
            .await
            .unwrap();
        assert_eq!(held, !discharged);
        assert_eq!(pending_to(&alice_wallet, ALICE, &bob).await, !discharged);
    }
}

#[tokio::test]
async fn should_not_restore_through_a_handle_whose_wallet_was_replaced() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (manager, old) = alice_with(&alice, &bob).await;
    let wallet_id = old.wallet_id();
    let kept = Arc::new(Mutex::new(Vec::new()));
    let sent = old
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            keep_entry(&kept),
        )
        .await;
    assert_matches!(
        source_of(&sent),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    let entry = kept.lock().unwrap()[0].clone();

    manager.remove_wallet(&wallet_id).await.unwrap();
    let replacement = manager
        .seeded_wallet(Network::Testnet, &seed(ALICE_PHRASE))
        .await;
    assert_eq!(replacement.wallet_id(), wallet_id);
    {
        let iw = replacement.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&wallet_id)
            .identity_manager
            .add_identity(alice.clone(), 0, wallet_id, &iw.persister)
            .unwrap();
    }
    let stale = old
        .test_dashpay()
        .restore_pending_private_contact_requests(std::slice::from_ref(&entry), &alice_crypto)
        .await;
    assert_matches!(stale, Err(PlatformWalletError::WalletNotFound(_)));
    managed(&replacement, ALICE, |managed| {
        assert!(!managed.dashpay().private_reply_pending(&bob.id()));
    })
    .await;
    let restored = replacement
        .test_dashpay()
        .restore_pending_private_contact_requests(&[entry], &alice_crypto)
        .await
        .unwrap();
    assert_eq!(restored, vec![(alice.id(), bob.id())]);
}

/// Alice's wallet, bound to a coordinator over a new store, holding one
/// unspent input note: the private payment expiry tests pay from it.
#[cfg(feature = "shielded")]
struct ExpiryFixture {
    _manager: PlatformWalletManager<RecordingPersistence>,
    persistence: Arc<RecordingPersistence>,
    wallet: Arc<PlatformWallet>,
    coordinator: Arc<NetworkShieldedCoordinator>,
    subwallet: SubwalletId,
    input: ShieldedNote,
    db_path: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

#[cfg(feature = "shielded")]
impl ExpiryFixture {
    async fn pay_at_anchor(&self) -> BinaryData {
        self.pay_unconfirmed(Self::ANCHOR, Self::ANCHOR_SET_HEIGHT)
            .await
    }

    async fn restore(&self) {
        self.wallet
            .restore_private_contact_payments(&self.coordinator)
            .await
            .unwrap();
    }

    const ANCHOR_SET_HEIGHT: u64 = 10;
    const ANCHOR: [u8; 32] = [0x7C; 32];

    fn exit(self) -> (tempfile::TempDir, std::path::PathBuf) {
        (self._dir, self.db_path)
    }

    async fn new() -> Self {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let persistence = RecordingPersistence::attesting(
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
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("tree.sqlite");
        let coordinator = Arc::new(NetworkShieldedCoordinator::new(
            Arc::clone(&wallet.identity().core.sdk),
            Network::Testnet,
            db_path.clone(),
            fixtures::open_store(&db_path),
        ));
        wallet
            .bind_shielded(&seed(ALICE_PHRASE), &[0], &coordinator)
            .await
            .unwrap();
        let subwallet = SubwalletId::new(wallet.wallet_id(), 0);
        let input = fixtures::note([0x11; 32], [0x12; 32], 1_000_000_000_000, vec![]);
        coordinator
            .store()
            .write()
            .await
            .save_note(subwallet, &input)
            .unwrap();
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

    fn prove_at(&self, height: u64) {
        let mut sdk = (*self.wallet.identity().core.sdk).clone();
        sdk.mock().set_response_height(height);
    }

    async fn pay_unconfirmed(&self, anchor: [u8; 32], anchor_height: u64) -> BinaryData {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = crypto_for(ALICE_PHRASE);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        let paid = Arc::new(Mutex::new(Vec::new()));
        let pay = {
            let store = Arc::clone(self.coordinator.store());
            let paid = Arc::clone(&paid);
            let subwallet = self.subwallet;
            let nullifier = self.input.nullifier;
            let (sender, recipient) = (alice.id(), bob.id());
            move |entry: BinaryData, started: PaymentStarted| async move {
                paid.lock().unwrap().push(entry.clone());
                let transition = private_contact_request_payment(entry);
                arm_redrive_before_broadcast(
                    &store,
                    subwallet,
                    Some([0x7D; 32]),
                    anchor,
                    vec![nullifier],
                    &transition,
                    "private document create from shielded pool",
                    Some(PaidContactRequest::Private(PrivateContactPayment {
                        sender: sender.to_buffer(),
                        recipient: recipient.to_buffer(),
                        account_reference: started.account_reference().unwrap(),
                    })),
                    Some(&started),
                    anchor_height,
                )
                .await?;
                Err::<WaitResult, _>(PlatformWalletError::ShieldedSpendUnconfirmed {
                    operation: "private document create from shielded pool",
                    reason: "the result wait timed out".to_string(),
                    refusal: None,
                })
            }
        };
        let sent = self
            .wallet
            .test_dashpay()
            .send_private(&alice, &bob, &alice_signer, &alice_crypto, pay)
            .await;
        assert_matches!(
            sent,
            Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
        );
        let entry = paid.lock().unwrap()[0].clone();
        entry
    }

    async fn journal_snapshot(
        &self,
    ) -> Vec<(WalletId, crate::wallet::shielded::PrivatePaymentRecord)> {
        private_payment_journal_snapshot(
            &*self.coordinator.store().read().await,
            [self.wallet.wallet_id()],
        )
    }

    async fn discharge(
        &self,
        journal: &[(WalletId, crate::wallet::shielded::PrivatePaymentRecord)],
        recorded: &HashSet<[u8; 32]>,
        scan_covered_height: Option<u64>,
    ) {
        self.coordinator
            .discharge_expired_private_payments(
                &self.coordinator.epoch_watch(),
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

    async fn journaled(&self) -> usize {
        self.coordinator
            .store()
            .read()
            .await
            .private_payment_journal(self.wallet.wallet_id())
            .unwrap()
            .len()
    }

    async fn send_again<F, Fut>(&self, pay: F) -> WalletResult<ContactRequest>
    where
        F: FnOnce(BinaryData, PaymentStarted) -> Fut + Send,
        Fut: Future<Output = WalletResult<WaitResult>> + Send,
    {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let alice_crypto = crypto_for(ALICE_PHRASE);
        let alice_signer = signer(ALICE_PHRASE, &alice);
        self.wallet
            .test_dashpay()
            .send_private(&alice, &bob, &alice_signer, &alice_crypto, pay)
            .await
    }

    async fn assert_kept(&self, case: &str) {
        assert_eq!(self.journaled().await, 1, "{case}: the record stays");
        let held = self.send_again(no_payment).await;
        assert_matches!(
            held,
            Err(PlatformWalletError::PrivateContactRequestPending(_)),
            "{case}: {held:?}"
        );
    }

    async fn assert_discharged(&self, case: &str) {
        assert_eq!(self.journaled().await, 0, "{case}: discharged");
        let retry = Arc::new(Mutex::new(Vec::new()));
        let retried = self.send_again(keep_entry(&retry)).await;
        assert_matches!(
            source_of(&retried),
            Err(PlatformWalletError::PrivateContactRequestPending(_)),
            "{case}: paid, not read back: {retried:?}"
        );
        assert_eq!(retry.lock().unwrap().len(), 1, "{case}: the retry pays");
        let reopened = FileBackedShieldedStore::open_file_view(&self.db_path, 100).unwrap();
        assert!(
            reopened
                .private_payment_journal(self.wallet.wallet_id())
                .unwrap()
                .is_empty(),
            "{case}: the reopened store keeps the discharge"
        );
    }
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_free_a_pair_whose_undelivered_settlement_was_cancelled_after_retirement() {
    use crate::wallet::shielded::{
        ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus,
    };
    use std::task::{Context, Waker};

    let fixture = ExpiryFixture::new().await;
    let pay = {
        let alice = identity(ALICE_PHRASE, ALICE);
        let bob = identity(BOB_PHRASE, BOB);
        let store = Arc::clone(fixture.coordinator.store());
        let persister = fixture.wallet.persister().clone();
        let wallet_id = fixture.wallet.wallet_id();
        let subwallet = fixture.subwallet;
        let input = fixture.input.clone();
        move |entry: BinaryData, started: PaymentStarted| async move {
            let account_reference = started.account_reference().unwrap();
            pay_private_document_with_outcome(
                &store,
                Some(&persister),
                wallet_id,
                subwallet,
                &[input],
                ShieldedActivityEntry {
                    fee: Some(0),
                    ..fixtures::outgoing([0x7D; 32], ShieldedActivityKind::ShieldedSpend, 0)
                },
                private_contact_request_payment(entry),
                PrivateContactPayment {
                    sender: alice.id().to_buffer(),
                    recipient: bob.id().to_buffer(),
                    account_reference,
                },
                &started,
                TestBroadcastOutcome::RefusedBeforeDelivery,
            )
            .await
        }
    };
    let wallet_id = fixture.wallet.wallet_id();
    let store = fixture.coordinator.store();
    let mut cx = Context::from_waker(Waker::noop());
    let mut send = Box::pin(fixture.send_again(pay));
    let mut held = store.write().await;
    let mut journaled = false;
    let mut retired = false;
    for _ in 0..64 {
        let records = held.private_payment_journal(wallet_id).unwrap().len();
        journaled |= records > 0;
        if journaled && records == 0 {
            retired = true;
            break;
        }
        let mut next = Box::pin(store.write());
        assert!(send.as_mut().poll(&mut cx).is_pending());
        assert!(next.as_mut().poll(&mut cx).is_pending());
        drop(held);
        assert!(send.as_mut().poll(&mut cx).is_pending());
        held = match next.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(guard) => guard,
            std::task::Poll::Pending => panic!("the test's write is next"),
        };
    }
    assert!(retired);
    assert_eq!(
        held.get_activity_by_entry_id(fixture.subwallet, &[0x7D; 32])
            .unwrap()
            .map(|entry| entry.status),
        Some(ShieldedActivityStatus::Pending)
    );
    drop(send);
    drop(held);

    let retry = Arc::new(Mutex::new(Vec::new()));
    let retried = fixture.send_again(keep_entry(&retry)).await;
    assert_matches!(
        source_of(&retried),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    assert_eq!(retry.lock().unwrap().len(), 1);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_hold_a_pair_and_its_sender_until_the_private_payment_resolves() {
    use crate::wallet::identity::network::master_key_lookup::test_support::expect_index_lookups;
    use crate::wallet::shielded::{ShieldedActivityEntry, ShieldedActivityKind};
    use dash_sdk::platform::identity_keys::{derive_identity_key, MASTER_KEY_ID};

    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let fixture = ExpiryFixture::new().await;
    let wallet_id = fixture.wallet.wallet_id();
    let paid = Arc::new(Mutex::new(Vec::new()));
    let pay = {
        let store = Arc::clone(fixture.coordinator.store());
        let persister = fixture.wallet.persister().clone();
        let subwallet = fixture.subwallet;
        let input = fixture.input.clone();
        let paid = Arc::clone(&paid);
        let (sender, recipient) = (alice.id(), bob.id());
        move |entry: BinaryData, started: PaymentStarted| async move {
            paid.lock().unwrap().push(entry.clone());
            let account_reference = started.account_reference().unwrap();
            pay_private_document_with_outcome(
                &store,
                Some(&persister),
                wallet_id,
                subwallet,
                &[input],
                ShieldedActivityEntry {
                    fee: Some(0),
                    ..fixtures::outgoing([0x7E; 32], ShieldedActivityKind::ShieldedSpend, 0)
                },
                private_contact_request_payment(entry),
                PrivateContactPayment {
                    sender: sender.to_buffer(),
                    recipient: recipient.to_buffer(),
                    account_reference,
                },
                &started,
                TestBroadcastOutcome::Unconfirmed,
            )
            .await
        }
    };
    let sent = fixture.send_again(pay).await;
    assert_matches!(
        sent,
        Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
    );
    let entry = paid.lock().unwrap()[0].clone();
    let commitment: [u8; 32] = entry.as_slice()[..32].try_into().unwrap();
    let remove = || async {
        let iw = fixture.wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&wallet_id)
            .identity_manager
            .remove_identity(&alice.id(), &iw.persister)
            .map(|_| ())
    };
    let refused = |result: &WalletResult<()>| {
        matches!(result, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
            if *recipient == bob.id())
    };
    let removed = remove().await;
    assert!(refused(&removed), "removal refused while held: {removed:?}");

    let public = fixture
        .wallet
        .test_dashpay()
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    assert_matches!(
        public,
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    let retry = Arc::new(Mutex::new(Vec::new()));
    let private = fixture.send_again(keep_entry(&retry)).await;
    assert_matches!(
        private,
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    assert!(retry.lock().unwrap().is_empty());

    publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
    fixture.wallet.test_dashpay().scan_four(&alice_crypto).await;
    managed(&fixture.wallet, ALICE, |managed| {
        assert!(!managed.dashpay().private_reply_pending(&bob.id()));
        assert!(!managed.dashpay().private_payments_unresolved());
    })
    .await;
    let persister = fixture.wallet.persister();
    assert!(persister.private_pair_journaled(&alice.id(), &bob.id()));
    assert_eq!(
        last_marker(&fixture.persistence.stored.lock().unwrap(), &alice.id()),
        Some(true)
    );
    let removed = remove().await;
    assert!(refused(&removed), "still refused: {removed:?}");

    fixture.restore().await;
    assert!(fixture
        .coordinator
        .store()
        .read()
        .await
        .private_payment_journal(wallet_id)
        .unwrap()
        .iter()
        .all(|record| record.commitment != commitment));
    assert!(!persister.private_pair_journaled(&alice.id(), &bob.id()));
    remove().await.unwrap();
    let mut on_chain = alice.clone();
    on_chain.add_public_key(IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 9,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::MASTER,
        contract_bounds: None,
        key_type: KeyType::ML_DSA_65_ECDSA_P384,
        read_only: false,
        data: BinaryData::new(
            derive_identity_key(
                &seed(ALICE_PHRASE),
                Network::Testnet,
                KeyType::ML_DSA_65_ECDSA_P384,
                0,
                MASTER_KEY_ID,
            )
            .unwrap()
            .public_key_data,
        ),
        disabled_at: None,
    }));
    let mut sdk = (*fixture.wallet.identity().core.sdk).clone();
    expect_index_lookups(
        &mut sdk,
        &seed(ALICE_PHRASE),
        Network::Testnet,
        0,
        &[(KeyType::ML_DSA_65_ECDSA_P384, on_chain)],
    )
    .await;
    fixture
        .wallet
        .identity()
        .load_identity_by_index_from_seed(0, &seed(ALICE_PHRASE))
        .await
        .unwrap()
        .unwrap();
    // Found by the read this call makes, so it answers it; the user knows of it from then on
    let found = fixture.send_again(no_payment).await.unwrap();
    assert!(found.came_privately());
    let private = fixture.send_again(keep_entry(&retry)).await;
    assert_matches!(
        source_of(&private),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    assert_eq!(retry.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn should_refuse_removing_a_sender_while_a_contact_request_is_in_flight() {
    use std::sync::Arc as StdArc;
    use tokio::sync::Notify;

    #[derive(Debug)]
    struct ParkedSigner {
        inner: simple_signer::signer::SimpleSigner,
        called: StdArc<Notify>,
        release: StdArc<Notify>,
    }
    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for ParkedSigner {
        async fn sign(
            &self,
            key: &IdentityPublicKey,
            data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            self.called.notify_one();
            self.release.notified().await;
            self.inner.sign(key, data).await
        }
        async fn sign_create_witness(
            &self,
            key: &IdentityPublicKey,
            data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            self.inner.sign_create_witness(key, data).await
        }
        fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
            self.inner.can_sign_with(key)
        }
    }

    let (alice, bob) = participants();
    for public in [true, false] {
        let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
        let wallet_id = alice_wallet.wallet_id();
        let mut sdk = (*alice_wallet.identity().core.sdk).clone();
        sdk.mock()
            .expect_fetch(
                (alice.id(), dashpay_contract().unwrap().id()),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .unwrap();
        let called = StdArc::new(Notify::new());
        let release = StdArc::new(Notify::new());
        let send = {
            let wallet = Arc::clone(&alice_wallet);
            let (alice_id, bob_id) = (alice.id(), bob.id());
            let (called, release) = (StdArc::clone(&called), StdArc::clone(&release));
            let alice_signer = signer(ALICE_PHRASE, &alice);
            tokio::spawn(async move {
                let signer = ParkedSigner {
                    inner: alice_signer,
                    called,
                    release,
                };
                let crypto = crypto_for(ALICE_PHRASE);
                if public {
                    wallet
                        .test_dashpay()
                        .send_contact_request_with_external_signer(
                            &alice_id,
                            &bob_id,
                            ContactRequestIntent::First,
                            ShieldedAddressChoice::Give,
                            None,
                            AutoAcceptProofSource::None,
                            &signer,
                            &crypto,
                        )
                        .await
                        .map(|_| ())
                } else {
                    wallet
                        .test_dashpay()
                        .send_private_contact_request(
                            &alice_id,
                            &bob_id,
                            ContactRequestIntent::First,
                            ShieldedAddressChoice::Give,
                            None,
                            AutoAcceptProofSource::None,
                            &signer,
                            &crypto,
                            |_: BinaryData, _: PaymentStarted| {
                                std::future::ready(Err::<WaitResult, _>(
                                    PlatformWalletError::ShieldedBroadcastFailed(
                                        "not paid in this test".to_string(),
                                    ),
                                ))
                            },
                        )
                        .await
                        .map(|_| ())
                }
            })
        };
        tokio::time::timeout(Duration::from_secs(5), called.notified())
            .await
            .unwrap();
        let removed = {
            let iw = alice_wallet.identity();
            let mut wm = iw.core.wallet_manager.write().await;
            wm.info_mut(&wallet_id)
                .identity_manager
                .remove_identity(&alice.id(), &iw.persister)
                .map(|_| ())
        };
        assert_matches!(&removed, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                if *recipient == bob.id(),
            "public {public}: {removed:?}");
        release.notify_one();
        let _ = send.await.unwrap();
        managed(&alice_wallet, ALICE, |_| {}).await;
    }
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_not_hold_a_pair_for_a_payment_whose_journal_records_were_not_saved() {
    use crate::wallet::shielded::{ShieldedActivityEntry, ShieldedActivityKind};

    let (alice, bob) = participants();
    let fixture = ExpiryFixture::new().await;
    let persister = fixture.wallet.persister().clone();
    let paid = pay_private_document_with_outcome(
        fixture.coordinator.store(),
        Some(&persister),
        fixture.wallet.wallet_id(),
        fixture.subwallet,
        &[],
        ShieldedActivityEntry {
            fee: Some(0),
            ..fixtures::outgoing([0x7F; 32], ShieldedActivityKind::ShieldedSpend, 0)
        },
        private_contact_request_payment(BinaryData::new(vec![0x5F; 589])),
        PrivateContactPayment {
            sender: alice.id().to_buffer(),
            recipient: bob.id().to_buffer(),
            account_reference: 1,
        },
        &PaymentStarted::default(),
        TestBroadcastOutcome::Unconfirmed,
    )
    .await;
    assert!(paid.is_err(), "{paid:?}");
    assert!(fixture
        .coordinator
        .store()
        .read()
        .await
        .private_payment_journal(fixture.wallet.wallet_id())
        .unwrap()
        .is_empty());
    assert!(!persister.private_pair_journaled(&alice.id(), &bob.id()));
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_release_an_absent_sender_s_pair_once_its_payment_is_discharged() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let wallet_id = alice_wallet.wallet_id();
    let commitment = [0x5C; 32];
    {
        let iw = alice_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&wallet_id)
            .identity_manager
            .remove_identity(&alice.id(), &iw.persister)
            .unwrap();
    }
    let view = alice_wallet.test_dashpay();
    let restored = view
        .restore_private_payments(&[(alice.id(), bob.id(), 1, commitment, None)], true)
        .await
        .unwrap();
    assert!(restored.is_empty());
    {
        let iw = alice_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&wallet_id)
            .identity_manager
            .add_identity(alice.clone(), 0, wallet_id, &iw.persister)
            .unwrap();
    }
    let send = |kept: Arc<Mutex<Vec<BinaryData>>>| {
        let view = alice_wallet.test_dashpay();
        let (alice_id, bob_id) = (alice.id(), bob.id());
        let (signer, crypto) = (&alice_signer, &alice_crypto);
        async move {
            view.send_private_contact_request(
                &alice_id,
                &bob_id,
                ContactRequestIntent::First,
                ShieldedAddressChoice::Give,
                None,
                AutoAcceptProofSource::None,
                signer,
                crypto,
                keep_entry(&kept),
            )
            .await
        }
    };
    let kept = Arc::new(Mutex::new(Vec::new()));
    let held = send(Arc::clone(&kept)).await;
    assert_matches!(
        held,
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    assert!(kept.lock().unwrap().is_empty());

    alice_wallet
        .persister()
        .note_discharged_private_entries([commitment]);
    let retried = send(Arc::clone(&kept)).await;
    assert_matches!(
        source_of(&retried),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    assert_eq!(kept.lock().unwrap().len(), 1);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_refuse_removing_a_sender_holding_a_restored_payment() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let view = alice_wallet.test_dashpay();
    let restored = view
        .restore_private_payments(&[(alice.id(), bob.id(), 1, [0x5E; 32], None)], true)
        .await
        .unwrap();
    assert_eq!(restored, vec![(alice.id(), bob.id())]);
    {
        let iw = alice_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let removed = wm
            .info_mut(&alice_wallet.wallet_id())
            .identity_manager
            .remove_identity(&alice.id(), &iw.persister);
        assert_matches!(&removed, Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                if *recipient == bob.id());
    }
    let public = view
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    assert_matches!(
        public,
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_discharge_a_reopened_heightless_journal_record_only_once_the_pool_reached_its_tree()
{
    const TREE: u64 = 4;

    let (alice, bob) = participants();
    let fixture = ExpiryFixture::new().await;
    let height = ExpiryFixture::ANCHOR_SET_HEIGHT;
    fixture.prove_at(height);
    let wallet_id = fixture.wallet.wallet_id();
    let record = PrivatePaymentRecord {
        account_index: 0,
        activity_id: [0x71; 32],
        anchor: ExpiryFixture::ANCHOR,
        anchor_height: None,
        commitment: [0x72; 32],
        payment: PrivateContactPayment {
            sender: alice.id().to_buffer(),
            recipient: bob.id().to_buffer(),
            account_reference: 1,
        },
        nullifiers: vec![fixture.input.nullifier],
        entry_hash: None,
        store_position: None,
    };
    {
        let mut store = fixture.coordinator.store().write().await;
        for leaf in 0..TREE {
            store
                .append_commitment(&[leaf as u8 + 1; 32], true)
                .unwrap();
        }
        store
            .journal_private_payments(wallet_id, std::slice::from_ref(&record))
            .unwrap();
    }
    let recorded = HashSet::new();
    let journal = fixture.journal_snapshot().await;
    assert_eq!(
        heightless_tree_bounds(&*fixture.coordinator.store().read().await, &[], &journal),
        None
    );
    fixture.discharge(&journal, &recorded, Some(height)).await;
    assert_eq!(fixture.journaled().await, 1);

    let reopened = NetworkShieldedCoordinator::new(
        Arc::clone(&fixture.wallet.identity().core.sdk),
        Network::Testnet,
        fixture.db_path.clone(),
        FileBackedShieldedStore::open_file_view(&fixture.db_path, 100).unwrap(),
    );
    let records = |coordinator: &NetworkShieldedCoordinator| {
        let store = Arc::clone(coordinator.store());
        async move {
            store
                .read()
                .await
                .private_payment_journal(wallet_id)
                .unwrap()
        }
    };
    let journal: Vec<(WalletId, PrivatePaymentRecord)> = records(&reopened)
        .await
        .into_iter()
        .map(|record| (wallet_id, record))
        .collect();
    assert_eq!(journal[0].1.anchor_height, None);
    let (tree_bound, anchor_floors) =
        heightless_tree_bounds(&*reopened.store().read().await, &[], &journal).unwrap();
    assert_eq!(tree_bound, TREE);
    let cases = [
        (
            height - 1,
            height - 1,
            (TREE - 1, height - 1),
            false,
            "a block behind",
        ),
        (
            height,
            height,
            (TREE - 1, height),
            false,
            "the pool short of the tree",
        ),
        (
            height,
            height,
            (TREE, height + 1),
            false,
            "the pool proved above the set",
        ),
        (
            height,
            height - 1,
            (TREE, height),
            false,
            "the scan below the set",
        ),
        (height, height, (TREE, height), true, "proven"),
    ];
    for (set_height, covered, (pool_leaves, pool_height), discharged, case) in cases {
        let heightless = HeightlessAnchorEvidence {
            tree_bound,
            pool_leaves,
            pool_height,
            anchor_floors: anchor_floors.clone(),
        };
        reopened
            .discharge_expired_private_payments(
                &reopened.epoch_watch(),
                &journal,
                PrunedAnchorEvidence {
                    recorded: &recorded,
                    height: set_height,
                    scan_covered_height: Some(covered),
                    heightless: Some(&heightless),
                },
            )
            .await;
        assert_eq!(records(&reopened).await.is_empty(), discharged, "{case}");
    }
    assert!(
        FileBackedShieldedStore::open_file_view(&fixture.db_path, 100)
            .unwrap()
            .private_payment_journal(wallet_id)
            .unwrap()
            .is_empty()
    );
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_not_read_the_store_again_for_an_entry_an_expiry_read_found() {
    use dash_sdk::dapi_grpc::platform::v0::GetPrivateDocumentEntriesRequest;
    use dash_sdk::platform::Query;

    let fixture = ExpiryFixture::new().await;
    let height = ExpiryFixture::ANCHOR_SET_HEIGHT;
    fixture.prove_at(height);
    let entry = fixture.pay_unconfirmed(ExpiryFixture::ANCHOR, height).await;
    publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
    let mut sdk = (*fixture.wallet.identity().core.sdk).clone();
    let request: GetPrivateDocumentEntriesRequest = PrivateDocumentEntriesQuery::new(
        dashpay_contract().unwrap().id(),
        PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
        0,
    )
    .query(&sdk.query_settings())
    .unwrap();
    let recorded = HashSet::new();
    let journal = fixture.journal_snapshot().await;

    let before = sdk.mock().request_count(&request).await;
    fixture.discharge(&journal, &recorded, Some(height)).await;
    let read = sdk.mock().request_count(&request).await;
    assert!(read > before);
    assert_eq!(fixture.journaled().await, 1);

    fixture.discharge(&journal, &recorded, Some(height)).await;
    assert_eq!(sdk.mock().request_count(&request).await, read);
    assert_eq!(fixture.journaled().await, 1);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_store_the_marker_cleared_once_a_read_back_payment_is_discharged() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let fixture = ExpiryFixture::new().await;
    let marker = || last_marker(&fixture.persistence.stored.lock().unwrap(), &alice.id());
    let entry = fixture.pay_at_anchor().await;
    assert_eq!(marker(), Some(true));
    fixture.restore().await;
    let persister = fixture.wallet.persister();
    assert!(persister.private_pair_journaled(&alice.id(), &bob.id()));

    publish(&fixture.wallet, 0, vec![entry.to_vec()]).await;
    let view = fixture.wallet.test_dashpay();
    view.scan_four(&alice_crypto).await;
    assert!(!pending_to(&fixture.wallet, ALICE, &bob).await);
    assert!(persister.private_pair_journaled(&alice.id(), &bob.id()));
    assert_eq!(marker(), Some(true));

    fixture
        .coordinator
        .discharge_read_back_private_payments()
        .await;
    assert_eq!(fixture.journaled().await, 0);
    assert!(!persister.private_pair_journaled(&alice.id(), &bob.id()));

    let public = view
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    assert_matches!(
        public,
        Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(
            _
        ))
    );
    assert_eq!(marker(), Some(false));

    let kept = Arc::new(scan_state_snapshot(&fixture.wallet, &alice.id(), marker().unwrap()).await);
    let manager = PlatformWalletManager::new(
        Arc::new(
            dashpay_sdk(
                &[&alice, &bob],
                vec![entry.to_vec()],
                PlatformVersion::latest(),
                None,
            )
            .await,
        ),
        Arc::clone(&kept),
        Arc::new(NoopEventHandler),
    );
    manager.load_from_persistor().await.unwrap();
    #[cfg(feature = "shielded")]
    let _store = {
        let dir = tempfile::tempdir().unwrap();
        manager
            .configure_shielded(dir.path().join("tree.sqlite"))
            .await
            .unwrap();
        dir
    };
    let restarted = manager
        .get_wallet(&fixture.wallet.wallet_id())
        .await
        .unwrap();
    assert!(!restarted.private_payments_held().await);
    assert!(
        restarted
            .test_dashpay()
            .private_contact_readiness(&alice.id())
            .await
            .unwrap()
            .private_payments_restored
    );
    let public = restarted
        .test_dashpay()
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    assert_matches!(
            public,
            Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(recipient))
                if recipient == bob.id());
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_not_take_a_store_page_completed_from_below_the_floor_as_absence() {
    let fixture = ExpiryFixture::new().await;
    let floor = ExpiryFixture::ANCHOR_SET_HEIGHT;
    let filler = |byte: u8| vec![byte; 64];
    let page = |start: u64, entries: Vec<Vec<u8>>, total: u64| {
        let mut page = store_page(start, entries);
        page.chunk_power = Some(1);
        page.total_count = total;
        page
    };
    let contract = dashpay_contract().unwrap();
    let query = |start| {
        PrivateDocumentEntriesQuery::new(
            contract.id(),
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            start,
        )
    };
    let mut sdk = (*fixture.wallet.identity().core.sdk).clone();
    {
        let mut mock = sdk.mock();
        for (start, page) in [
            (0, page(0, vec![filler(0xA0), filler(0xA1)], 4)),
            (2, page(2, vec![filler(0xA2)], 3)),
            (3, page(3, vec![filler(0xA3)], 4)),
        ] {
            mock.remove_fetch_expectation::<PrivateDocumentEntries, _>(query(start))
                .await;
            mock.expect_fetch(query(start), Some(page)).await.unwrap();
        }
        mock.set_response_height(floor)
            .set_response_height_for::<PrivateDocumentEntries, _>(query(2), floor - 1);
    }
    let candidates = HashSet::from([[0x72; 32]]);
    let below = fixture
        .coordinator
        .private_contact_requests_held(
            &(candidates)
                .iter()
                .map(|commitment| (*commitment, None))
                .collect(),
            0,
            floor,
        )
        .await;
    assert!(below.is_err(), "{below:?}");

    sdk.mock()
        .set_response_height_for::<PrivateDocumentEntries, _>(query(2), floor);
    let held = fixture
        .coordinator
        .private_contact_requests_held(
            &(candidates)
                .iter()
                .map(|commitment| (*commitment, None))
                .collect(),
            0,
            floor,
        )
        .await
        .unwrap();
    assert!(held.is_empty());
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_hold_the_journaled_pairs_of_a_wallet_re_created_under_its_id() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let alice_seed = seed(ALICE_PHRASE);
    let (alice_id, bob_id) = (alice.id(), bob.id());
    for configured_first in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tree.sqlite");
        let manager = PlatformWalletManager::new(
            Arc::new(dashpay_sdk(&[&alice, &bob], vec![], classical(), None).await),
            Arc::new(NoPersistence),
            Arc::new(NoopEventHandler),
        );
        let create = || {
            manager.create_wallet_from_seed_bytes(
                Network::Testnet,
                &alice_seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
        };
        let first = create().await.unwrap();
        let wallet_id = first.wallet_id();
        fixtures::open_store(&path)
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
            .unwrap();
        if configured_first {
            manager.configure_shielded(&path).await.unwrap();
            assert!(first
                .persister()
                .private_pair_journaled(&alice.id(), &bob.id()));
        }

        manager.remove_wallet(&wallet_id).await.unwrap();
        let recreated = create().await.unwrap();
        assert_eq!(recreated.wallet_id(), wallet_id);
        {
            let iw = recreated.identity();
            let mut wm = iw.core.wallet_manager.write().await;
            wm.info_mut(&wallet_id)
                .identity_manager
                .add_identity(alice.clone(), 0, wallet_id, &iw.persister)
                .unwrap();
        }
        let view = recreated.test_dashpay();
        let public = || {
            view.send_contact_request_with_external_signer(
                &alice_id,
                &bob_id,
                ContactRequestIntent::First,
                ShieldedAddressChoice::Give,
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
            )
        };
        if !configured_first {
            let held = public().await;
            assert_matches!(
                held,
                Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
            );
            manager.configure_shielded(&path).await.unwrap();
        }
        assert!(
            recreated
                .persister()
                .private_pair_journaled(&alice.id(), &bob.id()),
            "held from the journal, configured first: {configured_first}"
        );
        let pending = public().await;
        assert_matches!(
                pending,
                Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                    if recipient == bob.id(),
            "configured first: {configured_first}: {pending:?}");
    }
}

#[cfg(feature = "shielded")]
fn journal_alice_to_bob(path: &std::path::Path, wallet_id: WalletId) {
    let (alice, bob) = (identity(ALICE_PHRASE, ALICE), identity(BOB_PHRASE, BOB));
    fixtures::open_store(path)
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
        .unwrap();
}

async fn manager_on<P: PlatformWalletPersistence + 'static>(
    persistence: Arc<P>,
) -> PlatformWalletManager<P> {
    let (alice, bob) = (identity(ALICE_PHRASE, ALICE), identity(BOB_PHRASE, BOB));
    PlatformWalletManager::new(
        Arc::new(dashpay_sdk(&[&alice, &bob], vec![], classical(), None).await),
        persistence,
        Arc::new(NoopEventHandler),
    )
}

async fn create_holding<P: PlatformWalletPersistence + 'static>(
    manager: &PlatformWalletManager<P>,
    phrase: &str,
    own: &Identity,
) -> Arc<PlatformWallet> {
    let wallet = manager.seeded_wallet(Network::Testnet, &seed(phrase)).await;
    let iw = wallet.identity();
    let mut wm = iw.core.wallet_manager.write().await;
    wm.info_mut(&wallet.wallet_id())
        .identity_manager
        .add_identity(own.clone(), 0, wallet.wallet_id(), &iw.persister)
        .unwrap();
    drop(wm);
    wallet
}

/// A persister that kept a removed wallet's marked private scan state record, as
/// `ClientStartState::retained_private_contact_scan_states` asks, and holds nothing else of it.
struct RetainingPersistence {
    wallet_id: WalletId,
    owner: Identifier,
    capabilities: PersistenceCapabilities,
}

impl PlatformWalletPersistence for RetainingPersistence {
    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.capabilities
    }

    noop_persistence!(store);

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let mut state = ClientStartState::default();
        state.retained_private_contact_scan_states.insert(
            self.wallet_id,
            BTreeMap::from([(
                self.owner,
                PrivateContactRequestsPosition {
                    position: 7,
                    key_fingerprint: [0x5C; 32],
                    private_payments_unresolved: true,
                },
            )]),
        );
        Ok(state)
    }
}

#[tokio::test]
async fn should_hold_an_identity_whose_marked_record_outlived_its_wallet() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let wallet_id = {
        let manager = manager_on(RecordingPersistence::attesting(
            PersistenceCapabilities::NONE,
        ))
        .await;
        let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
        let wallet_id = first.wallet_id();
        manager.remove_wallet(&wallet_id).await.unwrap();
        wallet_id
    };
    for capabilities in [
        PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART,
        PersistenceCapabilities::NONE,
    ] {
        let manager = manager_on(Arc::new(RetainingPersistence {
            wallet_id,
            owner: alice.id(),
            capabilities,
        }))
        .await;
        let again = create_holding(&manager, ALICE_PHRASE, &alice).await;
        assert_eq!(again.wallet_id(), wallet_id);
        managed(&again, ALICE, |managed| {
            assert!(managed.dashpay().private_payments_unrestored());
            assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
        })
        .await;
        let public = again
            .test_dashpay()
            .send_public(&alice, &bob, &alice_signer, &alice_crypto)
            .await;
        assert_matches!(
            public,
            Err(PlatformWalletError::PrivateContactPaymentsNotRestored),
            "{capabilities:?}: {public:?}"
        );
    }
}

#[tokio::test]
async fn should_hold_a_loaded_identity_whose_record_a_persister_kept_marked() {
    let (alice, bob) = participants();
    let (_before_manager, before) = alice_with(&alice, &bob).await;
    let mut kept = scan_state_snapshot(&before, &alice.id(), false).await;
    kept.retained = BTreeMap::from([(
        before.wallet_id(),
        BTreeMap::from([(
            alice.id(),
            PrivateContactRequestsPosition {
                position: 3,
                key_fingerprint: [0x5C; 32],
                private_payments_unresolved: true,
            },
        )]),
    )]);
    let manager = PlatformWalletManager::new(
        Arc::new(dashpay_sdk(&[&alice, &bob], vec![], classical(), None).await),
        Arc::new(kept),
        Arc::new(NoopEventHandler),
    );
    manager.load_from_persistor().await.unwrap();
    let restarted = manager.registered_wallet(&before.wallet_id()).await;
    managed(&restarted, ALICE, |managed| {
        assert!(managed.dashpay().private_payments_unrestored());
    })
    .await;
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_hold_a_wallet_published_with_no_shielded_store_until_its_journal_is_read() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let attesting = || RecordingPersistence::for_scan();
    let (alice_id, bob_id) = (alice.id(), bob.id());
    let (alice_crypto, alice_signer) = (&alice_crypto, &alice_signer);
    let public = |wallet: Arc<PlatformWallet>| async move {
        wallet
            .test_dashpay()
            .send_contact_request_with_external_signer(
                &alice_id,
                &bob_id,
                ContactRequestIntent::First,
                ShieldedAddressChoice::Give,
                None,
                AutoAcceptProofSource::None,
                alice_signer,
                alice_crypto,
            )
            .await
    };
    let not_restored = |result: &WalletResult<Written<ContactRequestOutcome>>| {
        matches!(
            result,
            Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
        )
    };

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let manager = manager_on(attesting()).await;
    let fresh = create_holding(&manager, ALICE_PHRASE, &alice).await;
    assert!(fresh.private_payments_held().await);
    let held = public(Arc::clone(&fresh)).await;
    assert!(not_restored(&held), "{held:?}");
    manager.configure_shielded(&path).await.unwrap();
    assert!(!fresh.private_payments_held().await);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let before = manager_on(attesting()).await;
    let removed = create_holding(&before, ALICE_PHRASE, &alice).await;
    let wallet_id = removed.wallet_id();
    journal_alice_to_bob(&path, wallet_id);
    before.remove_wallet(&wallet_id).await.unwrap();
    drop(removed);
    drop(before);
    let after = manager_on(attesting()).await;
    let again = create_holding(&after, ALICE_PHRASE, &alice).await;
    assert_eq!(again.wallet_id(), wallet_id);
    let held = public(Arc::clone(&again)).await;
    assert!(not_restored(&held), "before configure: {held:?}");
    after.configure_shielded(&path).await.unwrap();
    assert!(again
        .persister()
        .private_pair_journaled(&alice.id(), &bob.id()));
    let pending = public(Arc::clone(&again)).await;
    assert_matches!(
            pending,
            Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                if recipient == bob.id());

    let manager = manager_on(RecordingPersistence::attesting(
        PersistenceCapabilities::NONE,
    ))
    .await;
    let unheld = create_holding(&manager, ALICE_PHRASE, &alice).await;
    assert!(!unheld.private_payments_held().await);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_not_hold_a_wallet_created_again_over_an_empty_journal() {
    let alice = identity(ALICE_PHRASE, ALICE);
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_on(RecordingPersistence::for_scan()).await;
    manager
        .configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .unwrap();
    let first = create_holding(&manager, ALICE_PHRASE, &alice).await;
    assert!(!first.private_payments_held().await);
    let wallet_id = first.wallet_id();
    manager.remove_wallet(&wallet_id).await.unwrap();
    let again = create_holding(&manager, ALICE_PHRASE, &alice).await;
    assert!(!again.private_payments_held().await);
}

#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_restore_a_wallet_registered_while_the_store_is_configured() {
    let alice = identity(ALICE_PHRASE, ALICE);
    for _ in 0..6 {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tree.sqlite");
        let manager = Arc::new(manager_on(RecordingPersistence::for_scan()).await);
        let configuring = {
            let manager = Arc::clone(&manager);
            tokio::spawn(async move { manager.configure_shielded(&path).await })
        };
        let wallet = create_holding(&manager, ALICE_PHRASE, &alice).await;
        configuring.await.unwrap().unwrap();
        let restored = tokio::time::timeout(Duration::from_secs(5), async {
            while wallet.private_payments_held().await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(restored.is_ok());
    }
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_restore_a_wallet_still_held_once_published_under_a_store_configured_since() {
    let alice = identity(ALICE_PHRASE, ALICE);
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_on(RecordingPersistence::for_scan()).await;
    manager
        .configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .unwrap();
    let wallet = create_holding(&manager, ALICE_PHRASE, &alice).await;
    wallet
        .persister()
        .hold_until_private_payments_restored()
        .await;
    manager
        .restore_private_payments_configured_since(&wallet)
        .await;
    assert!(!wallet.private_payments_held().await);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_read_the_journal_of_a_wallet_not_held_at_the_first_configure() {
    let (alice, bob) = participants();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let manager = manager_on(RecordingPersistence::attesting(
        PersistenceCapabilities::NONE,
    ))
    .await;
    let wallet = create_holding(&manager, ALICE_PHRASE, &alice).await;
    assert!(!wallet.private_payments_held().await);
    journal_alice_to_bob(&path, wallet.wallet_id());
    manager.configure_shielded(&path).await.unwrap();
    assert!(wallet
        .persister()
        .private_pair_journaled(&alice.id(), &bob.id()));
}

#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_configure_again_without_waiting_on_a_busy_store() {
    let (alice, bob) = participants();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let manager = manager_on(RecordingPersistence::for_scan()).await;
    manager.configure_shielded(&path).await.unwrap();
    let coordinator = manager.shielded_coordinator().await.unwrap();
    let scan = coordinator.store().write().await;
    let held = create_holding(&manager, BOB_PHRASE, &bob).await;
    assert!(held.private_payments_held().await);
    let again =
        tokio::time::timeout(Duration::from_secs(1), manager.configure_shielded(&path)).await;
    assert_matches!(again, Ok(Ok(())));
    drop(scan);
    let restored = tokio::time::timeout(Duration::from_secs(5), async {
        while held.private_payments_held().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(restored.is_ok());
    let _ = alice;
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_retry_an_unfinished_restoration_before_a_contact_request() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, wallet) = wallet_on(
        RecordingPersistence::for_scan(),
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        vec![],
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    journal_alice_to_bob(&path, wallet.wallet_id());
    let coordinator = Arc::new(NetworkShieldedCoordinator::new(
        Arc::clone(&wallet.identity().core.sdk),
        Network::Testnet,
        path.clone(),
        fixtures::open_store(&path),
    ));
    let scan = coordinator.store().write().await;
    let deferred = wallet
        .restore_private_payments_or_defer(&coordinator)
        .await
        .unwrap();
    deferred.abort();
    let _ = deferred.await;
    drop(scan);
    assert!(wallet.private_payments_held().await);
    let view = wallet.test_dashpay();
    let readiness = view.private_contact_readiness(&alice.id()).await.unwrap();
    assert!(!readiness.private_payments_restored);
    assert_eq!(readiness.private_payments_restore_failure, None);
    let public = view
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    assert_matches!(
            public,
            Err(PlatformWalletError::PrivateContactRequestPending(recipient))
                if recipient == bob.id());
    assert!(!wallet.private_payments_held().await);
}

/// A bound wallet restores from no coordinator but its own, nor from one of another network, and its
/// store stays the one it reads.
#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_restore_from_no_coordinator_but_the_wallet_s_own() {
    let (alice, bob) = participants();
    let persistence = RecordingPersistence::attesting(
        PersistenceCapabilities::SHIELDED_FVK_RESTART
            .union(PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART),
    );
    let (manager, wallet) =
        wallet_on(persistence, ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    manager
        .configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .unwrap();
    let own = manager.shielded_coordinator().await.unwrap();
    wallet
        .bind_shielded(&seed(ALICE_PHRASE), &[0], &own)
        .await
        .unwrap();
    for (name, network) in [("same", Network::Testnet), ("other", Network::Mainnet)] {
        let path = dir.path().join(name);
        let other = Arc::new(NetworkShieldedCoordinator::new(
            Arc::clone(&wallet.identity().core.sdk),
            network,
            path.clone(),
            fixtures::open_store(&path),
        ));
        let refused = wallet.restore_private_contact_payments(&other).await;
        assert!(refused.is_err(), "{network}");
        let store = wallet.persister().shielded_store().expect("still there");
        assert!(Arc::ptr_eq(&store, own.store()), "{network}");
    }
    wallet.restore_private_contact_payments(&own).await.unwrap();
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_report_why_a_restoration_failed_while_the_wallet_is_held() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, wallet) = wallet_on(
        RecordingPersistence::for_scan(),
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        vec![],
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    journal_alice_to_bob(&path, wallet.wallet_id());
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE shielded_private_payment_journal SET record = x'00'",
            [],
        )
        .unwrap();
    let coordinator = Arc::new(NetworkShieldedCoordinator::new(
        Arc::clone(&wallet.identity().core.sdk),
        Network::Testnet,
        path.clone(),
        fixtures::open_store(&path),
    ));
    let failed = wallet.restore_private_contact_payments(&coordinator).await;
    assert!(failed.is_err(), "{failed:?}");
    let view = wallet.test_dashpay();
    let readiness = view.private_contact_readiness(&alice.id()).await.unwrap();
    assert!(!readiness.private_payments_restored);
    assert!(
        readiness
            .private_payments_restore_failure
            .as_deref()
            .is_some_and(|reason| reason.contains("does not read back")),
        "{readiness:?}"
    );
    let latest = wallet
        .latest_contact_requests(&alice.id(), &bob.id())
        .await
        .unwrap();
    assert_eq!(latest.rotation, crate::RotationReadiness::EarlierUnsettled);
    let public = view
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    assert_matches!(
        public,
        Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
    );
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_free_a_pair_once_its_private_payment_provably_expired() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Case {
        Expired,
        AnchorRecorded,
        InputSpent,
        EntryAppended,
    }
    let height = ExpiryFixture::ANCHOR_SET_HEIGHT;
    for case in [
        Case::Expired,
        Case::AnchorRecorded,
        Case::InputSpent,
        Case::EntryAppended,
    ] {
        let fixture = ExpiryFixture::new().await;
        fixture.prove_at(height);
        let entry = fixture.pay_unconfirmed(ExpiryFixture::ANCHOR, height).await;
        match case {
            Case::InputSpent => {
                fixture
                    .coordinator
                    .store()
                    .write()
                    .await
                    .mark_spent(fixture.subwallet, &fixture.input.nullifier)
                    .unwrap();
            }
            Case::EntryAppended => publish(&fixture.wallet, 0, vec![entry.to_vec()]).await,
            Case::Expired | Case::AnchorRecorded => {}
        }
        let recorded: HashSet<[u8; 32]> = match case {
            Case::AnchorRecorded => HashSet::from([ExpiryFixture::ANCHOR]),
            _ => HashSet::new(),
        };
        let journal = fixture.journal_snapshot().await;
        fixture.discharge(&journal, &recorded, Some(height)).await;
        match case {
            Case::Expired | Case::InputSpent => {
                fixture.assert_discharged(&format!("{case:?}")).await;
            }
            Case::AnchorRecorded => fixture.assert_kept(&format!("{case:?}")).await,
            Case::EntryAppended => {
                assert_eq!(fixture.journaled().await, 1);
                let rotation = Arc::new(Mutex::new(Vec::new()));
                // Found by the read this call makes, so it answers it, and the next one pays
                fixture.send_again(no_payment).await.unwrap();
                let rotated = fixture.send_again(keep_entry(&rotation)).await;
                assert_matches!(
                    source_of(&rotated),
                    Err(PlatformWalletError::PrivateContactRequestPending(_))
                );
                assert_eq!(rotation.lock().unwrap().len(), 1);
                assert!(fixture.wallet.persister().has_read_back_private_entries());
            }
        }
    }
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_discharge_an_expired_private_payment_only_on_evidence_at_its_anchor_set_height() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Case {
        JournaledAfterSnapshot,
        ArmedAgainSinceSnapshot,
        AnchorReadAboveSet,
        ScanBelowSet,
        StoreBelowSet,
    }
    let height = ExpiryFixture::ANCHOR_SET_HEIGHT;
    let recorded = HashSet::new();
    for case in [
        Case::JournaledAfterSnapshot,
        Case::ArmedAgainSinceSnapshot,
        Case::AnchorReadAboveSet,
        Case::ScanBelowSet,
        Case::StoreBelowSet,
    ] {
        let fixture = ExpiryFixture::new().await;
        let before = fixture.journal_snapshot().await;
        fixture.prove_at(match case {
            Case::StoreBelowSet => height - 1,
            _ => height,
        });
        let anchor_height = match case {
            Case::AnchorReadAboveSet => height + 1,
            _ => height,
        };
        let entry = fixture
            .pay_unconfirmed(ExpiryFixture::ANCHOR, anchor_height)
            .await;
        let journal = match case {
            Case::JournaledAfterSnapshot => before,
            _ => fixture.journal_snapshot().await,
        };
        assert!(
            case == Case::JournaledAfterSnapshot || journal.len() == 1,
            "{case:?}: the snapshot holds the record"
        );
        if case == Case::ArmedAgainSinceSnapshot {
            let payment = journal[0].1.payment;
            arm_redrive_before_broadcast(
                fixture.coordinator.store(),
                fixture.subwallet,
                Some([0x7D; 32]),
                [0x7E; 32],
                vec![fixture.input.nullifier],
                &private_contact_request_payment(entry.clone()),
                "private document create from shielded pool",
                Some(PaidContactRequest::Private(payment)),
                None,
                height,
            )
            .await
            .unwrap();
        }
        let scan_covered_height = match case {
            Case::ScanBelowSet => Some(height - 1),
            _ => Some(height),
        };
        fixture
            .discharge(&journal, &recorded, scan_covered_height)
            .await;
        fixture.assert_kept(&format!("{case:?}")).await;
        if matches!(case, Case::ScanBelowSet | Case::StoreBelowSet) {
            fixture.prove_at(height);
            fixture.discharge(&journal, &recorded, Some(height)).await;
            fixture
                .assert_discharged(&format!("{case:?} at the set's height"))
                .await;
        }
    }
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_keep_only_candidate_commitments_from_the_store_read_for_expiry() {
    let fixture = ExpiryFixture::new().await;
    let held = [0xC1; 32];
    let absent = [0xC2; 32];
    let mut entries: Vec<Vec<u8>> = (0u32..2_000)
        .map(|index| {
            let mut entry = vec![0u8; 64];
            entry[..4].copy_from_slice(&index.to_be_bytes());
            entry[4] = 0xEE;
            entry
        })
        .collect();
    let mut candidate_entry = held.to_vec();
    candidate_entry.extend_from_slice(&[0u8; 32]);
    entries.insert(1_234, candidate_entry);
    publish(&fixture.wallet, 0, entries).await;
    let kept = fixture
        .coordinator
        .private_contact_requests_held(
            &(HashSet::from([held, absent]))
                .iter()
                .map(|commitment| (*commitment, None))
                .collect(),
            0,
            0,
        )
        .await
        .unwrap();
    assert_eq!(kept, HashSet::from([held]));
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_keep_a_pair_pending_once_its_payment_may_have_reached_the_network() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    for never_left in [false, true] {
        let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
        let failing = move |_: BinaryData, started: PaymentStarted| {
            started.mark();
            if never_left {
                started.note_never_delivered();
            }
            std::future::ready(Err::<WaitResult, _>(
                PlatformWalletError::ShieldedBroadcastFailed("rejected on its merits".to_string()),
            ))
        };
        let sent = alice_wallet
            .test_dashpay()
            .send_private(&alice, &bob, &alice_signer, &alice_crypto, failing)
            .await;
        assert_matches!(sent, Err(PlatformWalletError::ShieldedBroadcastFailed(_)));
        assert_eq!(pending_to(&alice_wallet, ALICE, &bob).await, !never_left);
    }
}

#[cfg(feature = "shielded")]
fn private_contact_request_payment(entry: BinaryData) -> dpp::state_transition::StateTransition {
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
        dashpay_contract().unwrap().id(),
        PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME.to_string(),
        vec![entry],
        vec![action.clone(), action],
        0,
        [7; 32],
        vec![8; 64],
        [9; 64],
        PlatformVersion::latest(),
    )
    .unwrap()
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_restore_a_request_whose_process_exited_during_its_result_wait() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("tree.sqlite");
    let coordinator_at = |db_path: std::path::PathBuf| {
        let store = fixtures::open_store(&db_path);
        Arc::new(NetworkShieldedCoordinator::new(
            fixtures::mock_sdk(),
            Network::Testnet,
            db_path,
            store,
        ))
    };

    let before = coordinator_at(db_path.clone());
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let subwallet = SubwalletId::new(alice_wallet.wallet_id(), 0);
    let pay = {
        let store = Arc::clone(before.store());
        move |entry: BinaryData, started: PaymentStarted| async move {
            let transition = private_contact_request_payment(entry);
            arm_redrive_before_broadcast(
                &store,
                subwallet,
                Some([0x77; 32]),
                [7; 32],
                vec![[1; 32]],
                &transition,
                "private document create from shielded pool",
                None,
                Some(&started),
                0,
            )
            .await?;
            std::future::pending::<()>().await;
            Ok(waited_at(ResponseMetadata::default()))
        }
    };
    let exited = tokio::time::timeout(
        Duration::from_millis(200),
        alice_wallet
            .test_dashpay()
            .send_private(&alice, &bob, &alice_signer, &alice_crypto, pay),
    )
    .await;
    assert!(exited.is_err());
    drop(before);

    let after = coordinator_at(db_path);
    let (_restarted_manager, restarted) = alice_with(&alice, &bob).await;
    assert_eq!(restarted.wallet_id(), alice_wallet.wallet_id());
    assert!(!pending_to(&restarted, ALICE, &bob).await);
    let restored = restarted
        .restore_pending_private_contact_requests(&after, &alice_crypto)
        .await
        .unwrap();
    assert_eq!(restored, vec![(alice.id(), bob.id())]);
    assert!(pending_to(&restarted, ALICE, &bob).await);
    let public = restarted
        .test_dashpay()
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    assert_matches!(
        public,
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
}

#[tokio::test]
async fn should_adopt_a_reply_another_accept_recorded_in_between() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (entry, received) = alice_to_bob([0x55; 43]).await;
    let (_manager, bob_wallet) = bob_with(&alice, &bob, vec![entry]).await;
    let view = bob_wallet.test_dashpay();
    view.scan_four(&bob_crypto).await;
    let first_done = Arc::new(tokio::sync::Notify::new());
    let reply = Arc::new(Mutex::new(Vec::new()));

    let second = view.accept_contact_request_replying_with(&received, &bob_crypto, || {
        let first_done = Arc::clone(&first_done);
        let (received, bob_signer, bob_crypto) = (&received, &bob_signer, &bob_crypto);
        async move {
            first_done.notified().await;
            view.send_private_reply(
                received,
                ShieldedAddressChoice::Give,
                bob_signer,
                bob_crypto,
                no_payment,
            )
            .await
        }
    });
    let first = async {
        let accepted = view
            .accept_private_contact_request(
                &received,
                ShieldedAddressChoice::Give,
                &bob_signer,
                &bob_crypto,
                append_entry(&bob_wallet, 1, vec![], &reply),
            )
            .await;
        first_done.notify_one();
        accepted
    };
    let (second, first) = tokio::join!(second, first);
    let first = first.unwrap().value;
    let second = second.unwrap().value;
    assert_eq!(
        second.contact.outgoing_request,
        first.contact.outgoing_request
    );
    assert_eq!(reply.lock().unwrap().len(), 1);
    assert!(!pending_to(&bob_wallet, BOB, &alice).await);
}

fn no_payment(_: BinaryData, _: PaymentStarted) -> std::future::Ready<WalletResult<WaitResult>> {
    panic!("nothing is paid")
}

async fn store_read(wallet: &PlatformWallet, identity_id: [u8; 32]) -> bool {
    managed(wallet, identity_id, |managed| {
        managed.dashpay().private_contact_requests_read()
    })
    .await
}

#[tokio::test]
async fn should_adopt_a_private_reply_paid_for_before_a_restart() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let bob_crypto = crypto_for(BOB_PHRASE);
    let alice_signer = signer(ALICE_PHRASE, &alice);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (_alice_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    alice_wallet
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            append_entry(&alice_wallet, 0, vec![], &kept),
        )
        .await
        .unwrap();
    let request_entry = kept.lock().unwrap().remove(0);

    let (_bob_manager, before) = wallet(
        BOB_PHRASE,
        &bob,
        &[&alice, &bob],
        vec![request_entry.to_vec()],
    )
    .await;
    before.test_dashpay().scan_four(&bob_crypto).await;
    let received = managed(&before, BOB, |managed| {
        managed.dashpay().incoming_request(&alice.id()).cloned()
    })
    .await
    .unwrap();
    let reply = Arc::new(Mutex::new(Vec::new()));
    let paid = before
        .test_dashpay()
        .accept_contact_request_replying_in_kind(
            &received,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
            keep_entry(&reply),
        )
        .await;
    assert_matches!(
        source_of(&paid),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    let reply_entry = reply.lock().unwrap().remove(0);

    let (_restarted_manager, restarted) = wallet(
        BOB_PHRASE,
        &bob,
        &[&alice, &bob],
        vec![request_entry.to_vec(), reply_entry.to_vec()],
    )
    .await;
    {
        let iw = restarted.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&restarted.wallet_id())
            .identity_manager
            .managed_identity_mut(&bob.id())
            .unwrap()
            .add_incoming_contact_request(received.clone(), &iw.persister)
            .unwrap();
    }
    assert!(!store_read(&restarted, BOB).await);
    let established = restarted
        .test_dashpay()
        .accept_contact_request_replying_in_kind(
            &received,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
            no_payment,
        )
        .await
        .unwrap()
        .value;
    assert_eq!(established.contact.contact_identity_id, alice.id());
    assert_eq!(established.contact.incoming_request, received);
    assert!(established.contact.outgoing_request.came_privately());
    assert!(store_read(&restarted, BOB).await);
    assert!(!pending_to(&restarted, BOB, &alice).await);
}

async fn add_incoming(wallet: &PlatformWallet, identity_id: [u8; 32], request: &ContactRequest) {
    let iw = wallet.identity();
    let mut wm = iw.core.wallet_manager.write().await;
    wm.info_mut(&wallet.wallet_id())
        .identity_manager
        .managed_identity_mut(&Identifier::from(identity_id))
        .unwrap()
        .add_incoming_contact_request(request.clone(), &iw.persister)
        .unwrap();
}

#[tokio::test]
async fn should_not_reply_publicly_after_a_restart_with_a_private_reply_unread() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let incoming = public_request(&alice, &bob, 3);
    let (_before_manager, before) = bob_with(&alice, &bob, vec![]).await;
    add_incoming(&before, BOB, &incoming).await;
    let reply = Arc::new(Mutex::new(Vec::new()));
    let paid = before
        .test_dashpay()
        .accept_private_contact_request(
            &incoming,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
            keep_entry(&reply),
        )
        .await;
    assert_matches!(
        source_of(&paid),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    let reply_entry = reply.lock().unwrap().remove(0).to_vec();

    let (_sending_manager, sending) = bob_with(&alice, &bob, vec![reply_entry.clone()]).await;
    add_incoming(&sending, BOB, &incoming).await;
    let view = sending.test_dashpay();
    let found = view
        .send_public(&bob, &alice, &bob_signer, &bob_crypto)
        .await
        .unwrap();
    assert!(found.came_privately(), "the reply answers the call");
    let public = view
        .send_public(&bob, &alice, &bob_signer, &bob_crypto)
        .await;
    assert_matches!(
            public,
            Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(contact))
                if contact == alice.id());

    let (_accepting_manager, accepting) = bob_with(&alice, &bob, vec![reply_entry]).await;
    add_incoming(&accepting, BOB, &incoming).await;
    let established = accepting
        .test_dashpay()
        .accept_contact_request_replying_in_kind(
            &incoming,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
            no_payment,
        )
        .await
        .unwrap()
        .value;
    assert_eq!(established.contact.contact_identity_id, alice.id());
    assert_eq!(established.contact.incoming_request, incoming);
    assert!(established.contact.outgoing_request.came_privately());
}

#[tokio::test]
async fn should_reply_privately_in_kind_once_a_restart_reads_a_private_request() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let bob_crypto = crypto_for(BOB_PHRASE);
    let alice_signer = signer(ALICE_PHRASE, &alice);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let public = public_request(&alice, &bob, 3);

    let (_alice_manager, alice_wallet) = alice_with(&alice, &bob).await;
    {
        let iw = alice_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&alice_wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap()
            .add_sent_contact_request(public.clone(), &iw.persister)
            .unwrap();
    }
    // It gave no shielded address that the private one would take away
    expect_sent_request(
        &alice_wallet,
        &alice,
        &bob,
        public.account_reference,
        Some(sent_request_document(
            &alice,
            &bob,
            public.account_reference,
        )),
    )
    .await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    alice_wallet
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            append_entry(&alice_wallet, 0, vec![], &kept),
        )
        .await
        .unwrap();
    let private_entry = kept.lock().unwrap().remove(0).to_vec();

    let (_bob_manager, bob_wallet) = bob_with(&alice, &bob, vec![private_entry]).await;
    add_incoming(&bob_wallet, BOB, &public).await;
    let reply = Arc::new(Mutex::new(Vec::new()));
    let accepted = bob_wallet
        .test_dashpay()
        .accept_contact_request_replying_in_kind(
            &public,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
            keep_entry(&reply),
        )
        .await;
    assert_matches!(
        source_of(&accepted),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    assert_eq!(reply.lock().unwrap().len(), 1);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_not_reply_publicly_after_a_restart_with_a_private_reply_unconfirmed() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let incoming = public_request(&alice, &bob, 3);
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("tree.sqlite");
    let coordinator_at = |db_path: std::path::PathBuf| {
        let store = fixtures::open_store(&db_path);
        let sdk = mock_testnet();
        Arc::new(NetworkShieldedCoordinator::new(
            Arc::new(sdk),
            Network::Testnet,
            db_path,
            store,
        ))
    };

    let before_coordinator = coordinator_at(db_path.clone());
    let (_before_manager, before) = bob_with(&alice, &bob, vec![]).await;
    add_incoming(&before, BOB, &incoming).await;
    let kept = Arc::new(snapshot(&before, &bob.id(), BOB_PHRASE).await);
    let subwallet = SubwalletId::new(before.wallet_id(), 0);
    let paid_entries = Arc::new(Mutex::new(Vec::new()));
    let pay = {
        let store = Arc::clone(before_coordinator.store());
        let paid_entries = Arc::clone(&paid_entries);
        let (sender, recipient) = (bob.id(), alice.id());
        move |entry: BinaryData, started: PaymentStarted| async move {
            paid_entries.lock().unwrap().push(entry.clone());
            let transition = private_contact_request_payment(entry);
            let payment = PrivateContactPayment {
                sender: sender.to_buffer(),
                recipient: recipient.to_buffer(),
                account_reference: started.account_reference().unwrap(),
            };
            arm_redrive_before_broadcast(
                &store,
                subwallet,
                Some([0x77; 32]),
                [7; 32],
                vec![[1; 32]],
                &transition,
                "private document create from shielded pool",
                Some(PaidContactRequest::Private(payment)),
                Some(&started),
                0,
            )
            .await?;
            Err::<WaitResult, _>(PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "private document create",
                reason: "the result wait timed out".to_string(),
                refusal: None,
            })
        }
    };
    let paid = before
        .test_dashpay()
        .accept_private_contact_request(
            &incoming,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
            pay,
        )
        .await;
    assert_matches!(
        paid,
        Err(PlatformWalletError::ShieldedSpendUnconfirmed { .. })
    );
    drop(before_coordinator);

    let after = coordinator_at(db_path);
    let restarted_manager = PlatformWalletManager::new(
        Arc::new(dashpay_sdk(&[&alice, &bob], vec![], classical(), None).await),
        kept,
        Arc::new(NoopEventHandler),
    );
    restarted_manager.load_from_persistor().await.unwrap();
    let restarted = restarted_manager
        .registered_wallet(&before.wallet_id())
        .await;
    assert!(!pending_to(&restarted, BOB, &alice).await);

    let accepted = restarted
        .test_dashpay()
        .accept_contact_request_replying_in_kind(
            &incoming,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
            no_payment,
        )
        .await;
    assert_matches!(
        accepted,
        Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
    );
    let public = restarted
        .test_dashpay()
        .send_public(&bob, &alice, &bob_signer, &bob_crypto)
        .await;
    assert_matches!(
        public,
        Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
    );

    restarted
        .bind_shielded(&seed(BOB_PHRASE), &[0], &after)
        .await
        .unwrap();
    assert!(pending_to(&restarted, BOB, &alice).await);
    {
        let scan = after.store().write().await;
        tokio::time::timeout(
            Duration::from_secs(5),
            restarted.bind_shielded(&seed(BOB_PHRASE), &[0], &after),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!restarted.private_payments_held().await);
        assert!(pending_to(&restarted, BOB, &alice).await);
        drop(scan);
    }
    assert!(!restarted.private_payments_held().await);
    assert!(pending_to(&restarted, BOB, &alice).await);

    let accepted = restarted
        .test_dashpay()
        .accept_contact_request_replying_in_kind(
            &incoming,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
            no_payment,
        )
        .await;
    assert_matches!(
            accepted,
            Err(PlatformWalletError::PrivateContactRequestPending(contact))
                if contact == alice.id());
    let public = restarted
        .test_dashpay()
        .send_public(&bob, &alice, &bob_signer, &bob_crypto)
        .await;
    assert_matches!(
            public,
            Err(PlatformWalletError::PrivateContactRequestPending(contact))
                if contact == alice.id());

    let entry = paid_entries.lock().unwrap().remove(0);
    publish(&restarted, 0, vec![entry.to_vec()]).await;
    restarted.test_dashpay().scan_four(&bob_crypto).await;
    assert!(!pending_to(&restarted, BOB, &alice).await);
    restarted
        .restore_private_contact_payments(&after)
        .await
        .unwrap();
    assert!(after
        .store()
        .read()
        .await
        .private_payment_journal(restarted.wallet_id())
        .unwrap()
        .is_empty());
    assert!(!pending_to(&restarted, BOB, &alice).await);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_restore_a_saved_payment_only_while_its_request_is_unrecorded() {
    use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;

    let (alice, bob) = participants();
    let (_manager, bob_wallet) = bob_with(&alice, &bob, vec![]).await;
    let reference = 5;
    let rotated = reference | (1 << ACCOUNT_REFERENCE_VERSION_SHIFT);
    {
        let iw = bob_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&bob_wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&bob.id())
            .unwrap()
            .add_sent_contact_request(public_request(&bob, &alice, reference), &iw.persister)
            .unwrap();
    }
    let view = bob_wallet.test_dashpay();

    let recorded = view
        .restore_private_payments(
            &[
                (bob.id(), alice.id(), reference, [9; 32], None),
                (alice.id(), bob.id(), reference, [8; 32], None),
            ],
            true,
        )
        .await
        .unwrap();
    assert!(recorded.is_empty(), "{recorded:?}");
    assert!(!pending_to(&bob_wallet, BOB, &alice).await);

    let rotation = view
        .restore_private_payments(&[(bob.id(), alice.id(), rotated, [9; 32], None)], true)
        .await
        .unwrap();
    assert_eq!(rotation, vec![(bob.id(), alice.id())]);
    assert!(pending_to(&bob_wallet, BOB, &alice).await);
}

#[tokio::test]
async fn should_send_publicly_on_a_network_below_protocol_version_15() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (_manager, bob_wallet) = wallet_at(
        Arc::new(NoPersistence),
        BOB_PHRASE,
        &bob,
        &[&alice, &bob],
        vec![],
        PlatformVersion::get(14).unwrap(),
        Some(14),
    )
    .await;
    let sent = bob_wallet
        .test_dashpay()
        .send_public(&bob, &alice, &bob_signer, &bob_crypto)
        .await;
    assert_matches!(source_of(&sent), Err(PlatformWalletError::Sdk(error))
            if error.to_string().contains("GetIdentityContractNonceRequest"));
    assert!(!store_read(&bob_wallet, BOB).await);
}

#[tokio::test]
async fn should_refuse_a_public_send_from_an_sdk_pinned_below_a_network_at_15() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    for verified_network in [Some(15), None] {
        let (_manager, bob_wallet) = wallet_at(
            Arc::new(NoPersistence),
            BOB_PHRASE,
            &bob,
            &[&alice, &bob],
            vec![],
            PlatformVersion::get(14).unwrap(),
            verified_network,
        )
        .await;
        let sent = bob_wallet
            .test_dashpay()
            .send_public(&bob, &alice, &bob_signer, &bob_crypto)
            .await;
        assert_matches!(
            &sent,
            Err(PlatformWalletError::Sdk(
                dash_sdk::Error::ProtocolVersionNotActive { .. }
            )),
            "verified {verified_network:?}: {sent:?}"
        );
    }
}

#[tokio::test]
async fn should_release_only_its_own_claim_across_a_wallet_re_creation() {
    let (alice, bob) = participants();
    let (manager, old_wallet) = alice_with(&alice, &bob).await;
    let old_claim = old_wallet
        .test_dashpay()
        .claim_public_pair(&alice.id(), &bob.id(), &OlderRequestAskedFor::First, false)
        .await
        .unwrap()
        .claimed();

    manager
        .remove_wallet(&old_wallet.wallet_id())
        .await
        .unwrap();
    let new_wallet = manager
        .seeded_wallet(Network::Testnet, &seed(ALICE_PHRASE))
        .await;
    assert_eq!(new_wallet.wallet_id(), old_wallet.wallet_id());
    {
        let iw = new_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&new_wallet.wallet_id())
            .identity_manager
            .add_identity(alice.clone(), 0, new_wallet.wallet_id(), &iw.persister)
            .unwrap();
    }
    #[cfg(feature = "shielded")]
    new_wallet.persister().private_payments_restored();
    let new_claim = new_wallet
        .test_dashpay()
        .claim_public_pair(&alice.id(), &bob.id(), &OlderRequestAskedFor::First, false)
        .await
        .unwrap()
        .claimed();
    let claimed = || async {
        managed(&new_wallet, ALICE, |managed| {
            managed.dashpay().public_contact_request_claimed(&bob.id())
        })
        .await
    };

    drop(old_claim);
    assert!(claimed().await);
    drop(new_claim);
    assert!(!claimed().await);
}

#[tokio::test]
async fn should_read_the_store_again_before_a_public_send_once_a_sender_is_unignored() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let (_manager, bob_wallet) = bob_with(&alice, &bob, vec![entry]).await;
    let view = bob_wallet.test_dashpay();
    view.ignore_contact_sender(&bob.id(), &alice.id())
        .await
        .unwrap();
    view.scan_four(&bob_crypto).await;
    assert!(store_read(&bob_wallet, BOB).await);
    assert!(
        managed(&bob_wallet, BOB, |managed| {
            managed.dashpay().incoming_request(&alice.id()).is_none()
        })
        .await
    );

    view.unignore_contact_sender(&bob.id(), &alice.id())
        .await
        .unwrap();
    assert!(!store_read(&bob_wallet, BOB).await);
    let public = view
        .send_public(&bob, &alice, &bob_signer, &bob_crypto)
        .await;
    assert_matches!(
            public,
            Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(contact))
                if contact == alice.id());
}

#[tokio::test]
async fn should_not_take_the_store_as_read_by_a_pass_a_sender_was_unignored_under() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let (entry, _) = alice_to_bob([0x55; 43]).await;
    let mut entries = vec![entry];
    entries.extend((1..=PRIVATE_SCAN_BATCH_PAGES as u8).map(|byte| vec![byte; 589]));
    let (_manager, bob_wallet) = bob_with(&alice, &bob, vec![]).await;
    publish_chunked(&bob_wallet, &entries, 1).await;
    let view = bob_wallet.test_dashpay();
    view.ignore_contact_sender(&bob.id(), &alice.id())
        .await
        .unwrap();

    let mut unignoring = HookedCrypto::new(BOB_PHRASE);
    unignoring.before_scan = Some({
        let bob_wallet = Arc::clone(&bob_wallet);
        let scans = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (bob_id, alice_id) = (bob.id(), alice.id());
        Arc::new(move || {
            let (bob_wallet, scans) = (Arc::clone(&bob_wallet), Arc::clone(&scans));
            Box::pin(async move {
                if scans.fetch_add(1, Ordering::SeqCst) == 1 {
                    bob_wallet
                        .test_dashpay()
                        .unignore_contact_sender(&bob_id, &alice_id)
                        .await
                        .unwrap();
                }
            })
        })
    });
    tokio::time::timeout(
        Duration::from_secs(10),
        view.sync_private_contact_requests(&unignoring, 64),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!store_read(&bob_wallet, BOB).await);

    let public = tokio::time::timeout(
        Duration::from_secs(10),
        view.send_public(&bob, &alice, &bob_signer, &bob_crypto),
    )
    .await
    .expect("the send's read does not deadlock");
    assert_matches!(
            public,
            Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(contact))
                if contact == alice.id());
}

#[tokio::test]
async fn should_refuse_a_private_send_until_the_store_reads_to_its_end() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, before) = alice_with(&alice, &bob).await;
    let kept = Arc::new(Mutex::new(Vec::new()));
    before
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            keep_entry(&kept),
        )
        .await
        .unwrap_err();
    let entry = kept.lock().unwrap().remove(0);

    let (_restarted_manager, restarted) =
        wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![entry.to_vec()]).await;
    let view = restarted.test_dashpay();
    macro_rules! send {
        ($pay:expr) => {
            view.send_private(&alice, &bob, &alice_signer, &alice_crypto, $pay)
                .await
        };
    }

    set_identity_known(&restarted, &bob, false).await;
    let held = send!(no_payment);
    assert_matches!(held, Err(PlatformWalletError::PrivateContactStoreNotRead(identity))
            if identity == alice.id());
    assert!(!store_read(&restarted, ALICE).await);
    assert!(!pending_to(&restarted, ALICE, &bob).await);

    let contract = dashpay_contract().unwrap();
    let page = PrivateDocumentEntriesQuery::new(
        contract.id(),
        PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
        0,
    );
    {
        let mut sdk = (*restarted.identity().core.sdk).clone();
        sdk.mock()
            .remove_fetch_expectation::<PrivateDocumentEntries, _>(page)
            .await;
    }
    let failed = send!(no_payment);
    assert_matches!(source_of(&failed), Err(PlatformWalletError::Sdk(_)));

    publish(&restarted, 0, vec![entry.to_vec()]).await;
    set_identity_known(&restarted, &bob, true).await;
    let found = send!(no_payment).unwrap();
    assert!(found.came_privately(), "the entry read answers the call");
    let paid = Arc::new(Mutex::new(Vec::new()));
    let sent = send!(keep_entry(&paid));
    assert_matches!(
        source_of(&sent),
        Err(PlatformWalletError::PrivateContactRequestPending(_))
    );
    assert_eq!(paid.lock().unwrap().len(), 1);
    assert!(store_read(&restarted, ALICE).await);
    managed(&restarted, ALICE, |managed| {
        assert!(managed.dashpay().outgoing_request(&bob.id()).is_some());
    })
    .await;
}

#[tokio::test]
async fn should_read_the_private_store_before_every_private_send() {
    let (alice, bob) = participants();
    let carol = identity(BOB_PHRASE, [0xC1; 32]);
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let alice_signer = signer(ALICE_PHRASE, &alice);
    let (_manager, alice_wallet) =
        wallet(ALICE_PHRASE, &alice, &[&alice, &bob, &carol], vec![]).await;
    let view = alice_wallet.test_dashpay();
    macro_rules! send {
        ($recipient:expr, $kept:expr) => {
            view.send_private_contact_request(
                &alice.id(),
                &$recipient,
                ContactRequestIntent::First,
                ShieldedAddressChoice::Give,
                None,
                AutoAcceptProofSource::None,
                &alice_signer,
                &alice_crypto,
                keep_entry($kept),
            )
            .await
        };
    }
    assert!(!store_read(&alice_wallet, ALICE).await);
    let read_when_paid = Arc::new(AtomicBool::new(false));
    view.send_private(
        &alice,
        &bob,
        &alice_signer,
        &alice_crypto,
        |_: BinaryData, started: PaymentStarted| {
            started.mark();
            let read_when_paid = Arc::clone(&read_when_paid);
            let wallet = &alice_wallet;
            async move {
                read_when_paid.store(store_read(wallet, ALICE).await, Ordering::SeqCst);
                Ok(waited_at(ResponseMetadata {
                    time_ms: BLOCK_TIME_MS,
                    ..Default::default()
                }))
            }
        },
    )
    .await
    .unwrap_err();
    assert!(read_when_paid.load(Ordering::SeqCst));

    let contract = dashpay_contract().unwrap();
    {
        let mut sdk = (*alice_wallet.identity().core.sdk).clone();
        sdk.mock()
            .remove_fetch_expectation::<PrivateDocumentEntries, _>(
                PrivateDocumentEntriesQuery::new(
                    contract.id(),
                    PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                    0,
                ),
            )
            .await;
    }
    let second = Arc::new(Mutex::new(Vec::new()));
    let sent = send!(carol.id(), &second);
    assert_matches!(source_of(&sent), Err(PlatformWalletError::Sdk(_)));
    assert!(second.lock().unwrap().is_empty());
    assert!(!pending_to(&alice_wallet, ALICE, &carol).await);
}

#[tokio::test]
async fn should_refuse_a_request_once_every_rotation_version_is_used() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let view = alice_wallet.test_dashpay();
    let kept = Arc::new(Mutex::new(Vec::new()));
    let sent = view
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            append_entry(&alice_wallet, 0, vec![], &kept),
        )
        .await
        .unwrap();
    assert_eq!(account_reference_version(sent.account_reference), 0);

    let mut exhausted = sent.clone();
    exhausted.account_reference = (sent.account_reference & 0x0FFF_FFFF) | (15 << 28);
    assert_eq!(account_reference_version(exhausted.account_reference), 15);
    {
        let iw = alice_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&alice_wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap()
            .add_sent_contact_request(exhausted, &iw.persister)
            .unwrap();
    }

    let result = view
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            |_: BinaryData, _: PaymentStarted| -> std::future::Ready<WalletResult<WaitResult>> {
                panic!("a request that repeats the tracked one is not paid for")
            },
        )
        .await;
    assert_matches!(&result, Err(PlatformWalletError::InvalidParameter(message))
            if message.contains("no account reference version is left"));
    assert!(!pending_to(&alice_wallet, ALICE, &bob).await);
}

#[tokio::test]
async fn should_keep_a_cursor_rewound_under_a_pass() {
    let alice = identity(ALICE_PHRASE, ALICE);
    let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[], vec![]).await;
    let iw = alice_wallet.identity();
    let mut wm = iw.core.wallet_manager.write().await;
    let managed = wm
        .info_mut(&alice_wallet.wallet_id())
        .identity_manager
        .managed_identity_mut(&alice.id())
        .unwrap();
    let mut scanned = ScannedIdentity {
        key_fingerprint: managed.private_scan_key_fingerprint(),
        identity_id: alice.id(),
        identity_index: 0,
        position: 0,
        failed: false,
        rewound: false,
    };
    scanned.advance(managed, 100);
    assert_eq!(managed.dashpay().private_contact_requests_position(), 100);
    let carol = identifier(0xC1);
    managed.ignore_sender(&carol);
    managed.unignore_sender(&carol);
    assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
    scanned.advance(managed, 200);
    scanned.advance(managed, 300);
    assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
    assert!(scanned.rewound);
}

#[test]
fn should_record_a_private_request_the_same_way_every_time() {
    let request = PrivateContactRequest {
        account_reference: 7,
        extended_public_key: [0x33; COMPACT_XPUB_LEN],
        account_label: Some("label".to_string()),
        auto_accept_proof: None,
        shielded_address: None,
    };
    let record = |commitment: [u8; 32]| {
        private_request_record(
            Identifier::from(ALICE),
            Identifier::from(BOB),
            1,
            2,
            &request,
            &commitment,
            &[9; 32],
            BLOCK_TIME_MS,
        )
    };
    assert_eq!(record([1; 32]), record([1; 32]));
    assert!(record([1; 32]).came_privately());
    assert_ne!(
        record([1; 32]).encrypted_public_key,
        record([2; 32]).encrypted_public_key
    );
    assert_eq!(
        decrypt_extended_public_key(&[9; 32], &record([1; 32]).encrypted_public_key).unwrap(),
        vec![0x33; COMPACT_XPUB_LEN]
    );
}

#[tokio::test]
async fn should_refuse_to_sync_an_identity_holding_a_key_with_no_slot() {
    let mut alice = identity(ALICE_PHRASE, ALICE);
    let far_key_id: KeyID = 0x8000_0000;
    alice.public_keys_mut().insert(
        far_key_id,
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: far_key_id,
            purpose: Purpose::DECRYPTION,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(
                PublicKey::from_secret_key(&identity_secret_key(BOB_PHRASE, DECRYPTION_KEY_ID))
                    .serialize()
                    .to_vec(),
            ),
            disabled_at: None,
        }),
    );
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice, &[&alice], vec![]).await;
    let crypto = crypto_for(ALICE_PHRASE);

    let error = wallet
        .test_dashpay()
        .sync_private_contact_requests(&crypto, usize::MAX)
        .await
        .unwrap_err();

    assert_matches!(&error, PlatformWalletError::InvalidIdentityData(_));
    let wm = wallet.identity().core.wallet_manager.read().await;
    let managed = wm
        .info(&wallet.wallet_id())
        .identity_manager
        .managed_identity(&alice.id())
        .unwrap();
    assert_eq!(managed.dashpay().private_contact_requests_position(), 0);
    assert!(!managed.dashpay().private_contact_requests_read());
}

const SECOND_SIGNING_KEY_ID: KeyID = 4;

fn with_a_second_signing_key(phrase: &str, identity: &Identity) -> Identity {
    let mut identity = identity.clone();
    identity.add_public_key(IdentityPublicKey::V0(IdentityPublicKeyV0 {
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
    identity
}

/// A host signer holding both signing keys of [`with_a_second_signing_key`] whose stored
/// private key for `SIGNING_KEY_ID` is not that key's. Like the hosts, it reports every key
/// available, since that check does not read the private key; asked to sign with
/// `SIGNING_KEY_ID` it answers with the signer's key-unavailable error, and it signs with
/// the other. It records each key it was asked to sign with, in order.
#[derive(Debug)]
struct FirstSigningKeyUnavailable {
    inner: simple_signer::signer::SimpleSigner,
    asked: Mutex<Vec<KeyID>>,
    disables: Option<(Arc<PlatformWallet>, Identifier, KeyID)>,
    replaces: Option<Arc<PlatformWallet>>,
}

impl FirstSigningKeyUnavailable {
    fn new(phrase: &str, identity: &Identity) -> Self {
        let mut inner = signer(phrase, identity);
        inner.add_identity_public_key(
            identity
                .get_public_key_by_id(SECOND_SIGNING_KEY_ID)
                .unwrap()
                .clone(),
            identity_secret_key(phrase, SECOND_SIGNING_KEY_ID).to_secret_bytes(),
        );
        Self {
            inner,
            asked: Mutex::default(),
            disables: None,
            replaces: None,
        }
    }

    fn replacing(phrase: &str, identity: &Identity, wallet: &Arc<PlatformWallet>) -> Self {
        Self {
            replaces: Some(Arc::clone(wallet)),
            ..Self::new(phrase, identity)
        }
    }

    fn disabling(
        phrase: &str,
        identity: &Identity,
        wallet: &Arc<PlatformWallet>,
        disables: KeyID,
    ) -> Self {
        Self {
            disables: Some((Arc::clone(wallet), identity.id(), disables)),
            ..Self::new(phrase, identity)
        }
    }

    fn asked(&self) -> Vec<KeyID> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl Signer<IdentityPublicKey> for FirstSigningKeyUnavailable {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        self.asked.lock().unwrap().push(key.id());
        if key.id() == SIGNING_KEY_ID {
            if let Some((wallet, identity_id, disables)) = &self.disables {
                let iw = wallet.identity();
                let mut wm = iw.core.wallet_manager.write().await;
                wm.info_mut(&wallet.wallet_id())
                    .managed_mut(identity_id)
                    .identity
                    .public_keys_mut()
                    .get_mut(disables)
                    .unwrap()
                    .set_disabled_at(1);
            }
            if let Some(wallet) = &self.replaces {
                use crate::wallet::core::WalletGeneration;

                let iw = wallet.identity();
                let mut wm = iw.core.wallet_manager.write().await;
                wm.info_mut(&wallet.wallet_id()).generation = Arc::new(WalletGeneration::new());
            }
            return Err(ProtocolError::Generic(format!(
                "{}the stored private key is not key {}'s",
                crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX,
                key.id()
            )));
        }
        self.inner.sign(key, data).await
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("a contact request creates no witness")
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

#[tokio::test]
async fn should_sign_a_public_request_with_the_next_key_the_signer_holds() {
    let alice = with_a_second_signing_key(ALICE_PHRASE, &identity(ALICE_PHRASE, ALICE));
    let bob = identity(BOB_PHRASE, BOB);
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let alice_signer = FirstSigningKeyUnavailable::new(ALICE_PHRASE, &alice);
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    expect_dashpay_nonce(&alice_wallet, &alice, 3).await;

    let sent = alice_wallet
        .test_dashpay()
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;

    assert_matches!(&sent, Err(PlatformWalletError::Sdk(error))
            if error.is_state_transition_result_unconfirmed());
    assert_eq!(
        alice_signer.asked(),
        vec![SIGNING_KEY_ID, SECOND_SIGNING_KEY_ID]
    );
    let (transition, _) = unconfirmed_to(&alice_wallet, ALICE, &bob).await.unwrap();
    assert_eq!(
        transition.signature_public_key_id(),
        Some(SECOND_SIGNING_KEY_ID)
    );
    assert!(broadcasts_of(&alice_wallet, &transition).await > 0);
}

/// The key id of the key a key exchange is written to in the provisioning tests.
const KEY_EXCHANGE_KEY_ID: KeyID = 4;

/// The protocol version before the key exchange contract: no key is provisioned there. It is
/// also the last whose DashPay takes the two older kinds of contact request.
fn classical() -> &'static PlatformVersion {
    PlatformVersion::get(15).expect("protocol version 15")
}

/// The `ML_KEM_768_ECDH_P384` public key `phrase`'s seed derives at identity index 0 and
/// `key_id` in the hardened tree.
fn ml_kem_public_key(phrase: &str, key_id: KeyID) -> Vec<u8> {
    use dpp::identity::identity_public_key::hardened_derivation::derive_seed_tree_identity_private_key;
    use dpp::util::ml_kem_768_ecdh_p384;

    let private_key = derive_seed_tree_identity_private_key(
        &seed(phrase),
        Network::Testnet,
        KeyType::ML_KEM_768_ECDH_P384,
        0,
        key_id,
    )
    .expect("the ML-KEM key derives");
    let private_key: &[u8; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE] = private_key
        .as_slice()
        .try_into()
        .expect("an ML-KEM private key");
    ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(private_key)
        .expect("the encapsulation key")
        .to_vec()
}

/// [`identity`] with the key a key exchange is written to at [`KEY_EXCHANGE_KEY_ID`]: an
/// `ML_KEM_768_ECDH_P384` DECRYPTION key bound to the key exchange contract's
/// `keyExchange` type, as `phrase`'s seed derives it.
fn identity_with_key_exchange_key(phrase: &str, id: [u8; 32]) -> Identity {
    let mut identity = identity(phrase, id);
    identity.add_public_key(IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: KEY_EXCHANGE_KEY_ID,
        purpose: Purpose::DECRYPTION,
        security_level: SecurityLevel::MEDIUM,
        contract_bounds: Some(
            dpp::identity::contract_bounds::ContractBounds::SingleContractDocumentType {
                id: dpp::data_contracts::SystemDataContract::KeyExchange.id(),
                document_type_name:
                    dash_sdk::platform::key_exchange::KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string(),
            },
        ),
        key_type: KeyType::ML_KEM_768_ECDH_P384,
        read_only: false,
        data: BinaryData::new(ml_kem_public_key(phrase, KEY_EXCHANGE_KEY_ID)),
        disabled_at: None,
    }));
    identity
}

/// The key id [`identity_with_key_exchange_keys`] holds the key that signs exchanges at.
const KEY_EXCHANGE_SIGNING_KEY_ID: KeyID = 5;

/// [`identity_with_key_exchange_key`] with the key that signs exchanges too, at
/// [`KEY_EXCHANGE_SIGNING_KEY_ID`]: the wallet's `key_exchange_signing_key` for `phrase`'s seed.
fn identity_with_key_exchange_keys(phrase: &str, id: [u8; 32]) -> Identity {
    let mut identity = identity_with_key_exchange_key(phrase, id);
    identity.add_public_key(
        key_exchange_signing_key(
            &seed(phrase),
            Network::Testnet,
            0,
            KEY_EXCHANGE_SIGNING_KEY_ID,
        )
        .expect("the signing key derives")
        .key,
    );
    identity
}

/// [`wallet_at`] at `platform_version`, on a network a verified answer showed at
/// `network_version`.
async fn wallet_proved_at(
    phrase: &str,
    own: &Identity,
    known: &[&Identity],
    platform_version: &'static PlatformVersion,
    network_version: u32,
) -> (PlatformWalletManager<NoPersistence>, Arc<PlatformWallet>) {
    wallet_at(
        Arc::new(NoPersistence),
        phrase,
        own,
        known,
        vec![],
        platform_version,
        Some(network_version),
    )
    .await
}

/// The wallet tells a host whether an identity has yet to add the keys it holds for key
/// exchanges, and where: the key ids after the identity's highest, at its identity index, the
/// key an exchange is written to first. It derives the keys there from its own seed only, and
/// reads no seed to say none is needed. An identity that holds one of the two is given a slot
/// for the other alone. On a network that proves a version without key exchanges none of
/// this applies.
#[tokio::test]
async fn should_give_the_slot_of_the_key_exchange_keys_an_identity_lacks_and_derive_them() {
    let with_keys = identity_with_key_exchange_keys(ALICE_PHRASE, ALICE);
    let with_key = identity_with_key_exchange_key(ALICE_PHRASE, ALICE);
    let without = without_key(&with_key, KEY_EXCHANGE_KEY_ID);
    let bob = identity(BOB_PHRASE, BOB);
    let latest = PlatformVersion::latest();

    let (_manager, alice_wallet) = wallet_proved_at(
        ALICE_PHRASE,
        &with_key,
        &[&with_key, &bob],
        latest,
        latest.protocol_version,
    )
    .await;
    let iw = alice_wallet.identity();
    let slot = iw
        .key_exchange_key_slot(&with_key.id())
        .await
        .expect("an answer")
        .expect("the identity lacks the signing key");
    assert_eq!(slot.recipient_key_id, None, "it holds the key written to");
    assert_eq!(slot.signing_key_id, Some(KEY_EXCHANGE_KEY_ID + 1));
    let derived = iw
        .key_exchange_keys_at(&seed(ALICE_PHRASE), &slot)
        .await
        .expect("the wallet's own seed derives it");
    assert_eq!(derived.len(), 1);
    assert_eq!(derived[0].key.key_type(), KeyType::ECDSA_P384);
    assert_eq!(derived[0].key.security_level(), SecurityLevel::MEDIUM);

    let (_manager, alice_wallet) = wallet_proved_at(
        ALICE_PHRASE,
        &with_keys,
        &[&with_keys, &bob],
        latest,
        latest.protocol_version,
    )
    .await;
    let iw = alice_wallet.identity();
    assert_eq!(
        iw.key_exchange_key_slot(&with_keys.id())
            .await
            .expect("a slot"),
        None
    );
    assert!(!iw
        .identity_needs_key_exchange_keys(&with_keys.id())
        .await
        .expect("the answer"));

    let (_manager, alice_wallet) = wallet_proved_at(
        ALICE_PHRASE,
        &without,
        &[&without, &bob],
        latest,
        latest.protocol_version,
    )
    .await;
    let iw = alice_wallet.identity();
    let slot = iw
        .key_exchange_key_slot(&without.id())
        .await
        .expect("an answer")
        .expect("the identity lacks the key");
    // Keys 0, 1 and 2 remain: the keys go after them, the key written to first.
    assert_eq!(slot.recipient_key_id, Some(DECRYPTION_KEY_ID + 1));
    assert_eq!(slot.signing_key_id, Some(DECRYPTION_KEY_ID + 2));
    assert_eq!(slot.identity_index, 0);
    assert_eq!(slot.identity_id, without.id());
    assert!(iw
        .identity_needs_key_exchange_keys(&without.id())
        .await
        .expect("the answer"));
    let derived = iw
        .key_exchange_keys_at(&seed(ALICE_PHRASE), &slot)
        .await
        .expect("the wallet's own seed derives them");
    assert_eq!(derived.len(), 2);
    let recipient_key_id = DECRYPTION_KEY_ID + 1;
    assert_eq!(derived[0].key.id(), recipient_key_id);
    assert_eq!(
        derived[0].key.data().as_slice(),
        ml_kem_public_key(ALICE_PHRASE, recipient_key_id).as_slice(),
        "the key the identity registers at that id"
    );
    assert_eq!(derived[0].key.purpose(), Purpose::DECRYPTION);
    assert_eq!(derived[1].key.id(), recipient_key_id + 1);
    assert_eq!(
        derived[1].key,
        key_exchange_signing_key(
            &seed(ALICE_PHRASE),
            Network::Testnet,
            0,
            recipient_key_id + 1
        )
        .expect("the signing key")
        .key
    );
    let refused = iw.key_exchange_keys_at(&seed(BOB_PHRASE), &slot).await;
    assert!(
        matches!(
            source_of(&refused),
            Err(PlatformWalletError::SeedMismatch { .. })
        ),
        "{refused:?}"
    );

    // A network that proves protocol version 15 has no key exchanges: no slot.
    let (_manager, alice_wallet) =
        wallet_proved_at(ALICE_PHRASE, &without, &[&without, &bob], classical(), 15).await;
    assert_eq!(
        alice_wallet
            .identity()
            .key_exchange_key_slot(&without.id())
            .await
            .expect("an answer"),
        None
    );
}

/// Whether the key is needed is the network's proved version's answer, not the SDK's: an
/// SDK pinned at the latest version on a network that proves 15 offers no slot, and one
/// pinned at 15 on a network that proves the latest is told the identity lacks the key
/// and refused the key it cannot build an identity update with.
#[tokio::test]
async fn should_decide_the_key_exchange_key_by_the_network_version_not_the_sdk_pin() {
    let without = without_key(
        &identity_with_key_exchange_key(ALICE_PHRASE, ALICE),
        KEY_EXCHANGE_KEY_ID,
    );
    let bob = identity(BOB_PHRASE, BOB);
    let latest = PlatformVersion::latest();

    let (_manager, ahead) =
        wallet_proved_at(ALICE_PHRASE, &without, &[&without, &bob], latest, 15).await;
    assert_eq!(
        ahead
            .identity()
            .key_exchange_key_slot(&without.id())
            .await
            .expect("an answer"),
        None,
        "an SDK pinned above the network offers no key the network does not take"
    );

    let (_manager, behind) = wallet_proved_at(
        ALICE_PHRASE,
        &without,
        &[&without, &bob],
        classical(),
        latest.protocol_version,
    )
    .await;
    let slot = behind
        .identity()
        .key_exchange_key_slot(&without.id())
        .await
        .expect("an answer")
        .expect("the network has key exchanges");
    // Asked with no seed, as a host asks before it unlocks the mnemonic
    let refused = behind
        .identity()
        .refuse_if_sdk_cannot_add_key_exchange_keys(&slot);
    assert!(
        matches!(
            source_of(&refused),
            Err(PlatformWalletError::IdentityKeysNeedNewerSdkVersion { .. })
        ),
        "{refused:?}"
    );
    let refused = behind
        .identity()
        .key_exchange_keys_at(&seed(ALICE_PHRASE), &slot)
        .await;
    assert!(
        matches!(
            source_of(&refused),
            Err(PlatformWalletError::IdentityKeysNeedNewerSdkVersion { .. })
        ),
        "{refused:?}"
    );
}

/// The slot is planned from the identity as the network holds it, not the wallet's cache:
/// a key another device added at the id after the cached highest moves the slot past it,
/// and an update that landed without its confirmation, so the network already holds the
/// key, leaves nothing to add.
#[tokio::test]
async fn should_plan_the_key_exchange_key_slot_from_the_identity_the_network_holds() {
    let with_keys = identity_with_key_exchange_keys(ALICE_PHRASE, ALICE);
    let without = without_key(
        &identity_with_key_exchange_key(ALICE_PHRASE, ALICE),
        KEY_EXCHANGE_KEY_ID,
    );
    let bob = identity(BOB_PHRASE, BOB);
    let latest = PlatformVersion::latest();

    let mut public_keys = without.public_keys().clone();
    let mut another = public_keys.get(&DECRYPTION_KEY_ID).expect("a key").clone();
    let IdentityPublicKey::V0(v0) = &mut another else {
        panic!("a v0 key");
    };
    v0.id = DECRYPTION_KEY_ID + 1;
    v0.data = vec![3u8; 33].into();
    public_keys.insert(DECRYPTION_KEY_ID + 1, another);
    let added_elsewhere = Identity::V0(IdentityV0 {
        id: without.id(),
        public_keys,
        balance: without.balance(),
        revision: without.revision() + 1,
    });

    let (_manager, alice_wallet) = wallet_proved_at(
        ALICE_PHRASE,
        &without,
        &[&added_elsewhere, &bob],
        latest,
        latest.protocol_version,
    )
    .await;
    let slot = alice_wallet
        .identity()
        .key_exchange_key_slot(&without.id())
        .await
        .expect("an answer")
        .expect("the identity lacks the key");
    assert_eq!(
        (slot.recipient_key_id, slot.signing_key_id),
        (Some(DECRYPTION_KEY_ID + 2), Some(DECRYPTION_KEY_ID + 3)),
        "past the key another device added"
    );

    let (_manager, alice_wallet) = wallet_proved_at(
        ALICE_PHRASE,
        &without,
        &[&with_keys, &bob],
        latest,
        latest.protocol_version,
    )
    .await;
    assert_eq!(
        alice_wallet
            .identity()
            .key_exchange_key_slot(&without.id())
            .await
            .expect("an answer"),
        None,
        "the network already holds the keys"
    );
}

/// A slot derives a key only on the wallet that holds its identity at its identity
/// index: a slot for an identity the wallet does not hold, or at another index, is
/// refused before the seed is read, as a key derived there is not the one the identity's
/// wallet opens exchanges with.
#[tokio::test]
async fn should_derive_the_key_exchange_key_only_for_a_slot_of_this_wallet() {
    let without = without_key(
        &identity_with_key_exchange_key(ALICE_PHRASE, ALICE),
        KEY_EXCHANGE_KEY_ID,
    );
    let bob = identity(BOB_PHRASE, BOB);
    let latest = PlatformVersion::latest();
    let (_manager, alice_wallet) = wallet_proved_at(
        ALICE_PHRASE,
        &without,
        &[&without, &bob],
        latest,
        latest.protocol_version,
    )
    .await;
    let iw = alice_wallet.identity();
    let slot = iw
        .key_exchange_key_slot(&without.id())
        .await
        .expect("an answer")
        .expect("the identity lacks the key");

    let of_another_identity = KeyExchangeKeySlot {
        identity_id: bob.id(),
        ..slot.clone()
    };
    let refused = iw
        .key_exchange_keys_at(&seed(ALICE_PHRASE), &of_another_identity)
        .await;
    assert!(
        matches!(
            source_of(&refused),
            Err(PlatformWalletError::IdentityNotFound(id)) if *id == bob.id()
        ),
        "{refused:?}"
    );

    let at_another_index = KeyExchangeKeySlot {
        identity_index: slot.identity_index + 1,
        ..slot.clone()
    };
    let refused = iw
        .key_exchange_keys_at(&seed(ALICE_PHRASE), &at_another_index)
        .await;
    assert!(
        matches!(
            source_of(&refused),
            Err(PlatformWalletError::KeyDerivation(_))
        ),
        "{refused:?}"
    );

    // Another wallet that holds the same identity at the same index, from the same seed
    // (a wallet restored beside this one, or one that found the identity after a master
    // key rotation): the slot is this wallet's, and the other wallet does not derive at it
    let (_other_manager, other_wallet) = wallet_proved_at(
        ALICE_PHRASE,
        &without,
        &[&without, &bob],
        latest,
        latest.protocol_version,
    )
    .await;
    let refused = other_wallet
        .identity()
        .key_exchange_keys_at(&seed(ALICE_PHRASE), &slot)
        .await;
    assert!(
        matches!(
            source_of(&refused),
            Err(PlatformWalletError::KeyDerivation(message)) if message.contains("another wallet")
        ),
        "{refused:?}"
    );
    // The wallet that gave it still derives there
    iw.key_exchange_keys_at(&seed(ALICE_PHRASE), &slot)
        .await
        .expect("the issuing wallet derives the key");
}

/// The answer is about an identity this wallet holds, on every network: one it does not
/// hold is `IdentityNotFound` there too, and a wallet removed since its handle was taken is
/// `WalletNotFound`, not an answer about whatever wallet the manager holds under its id.
#[tokio::test]
async fn should_answer_the_key_exchange_key_check_only_for_a_held_identity_of_the_wallet() {
    let alice = identity(ALICE_PHRASE, ALICE);
    let bob = identity(BOB_PHRASE, BOB);
    for (platform_version, network_version) in [
        (
            PlatformVersion::latest(),
            PlatformVersion::latest().protocol_version,
        ),
        (classical(), 15),
    ] {
        let (manager, alice_wallet) = wallet_proved_at(
            ALICE_PHRASE,
            &alice,
            &[&alice, &bob],
            platform_version,
            network_version,
        )
        .await;
        let iw = alice_wallet.identity().clone();
        let not_held = iw.identity_needs_key_exchange_keys(&bob.id()).await;
        assert!(
            matches!(
                source_of(&not_held),
                Err(PlatformWalletError::IdentityNotFound(id)) if *id == bob.id()
            ),
            "{network_version}: {not_held:?}"
        );

        manager
            .remove_wallet(&alice_wallet.wallet_id())
            .await
            .expect("removed");
        let removed = iw.identity_needs_key_exchange_keys(&alice.id()).await;
        assert!(
            matches!(
                source_of(&removed),
                Err(PlatformWalletError::WalletNotFound(_))
            ),
            "{network_version}: {removed:?}"
        );
    }
}

/// An identity of `ALICE_PHRASE`'s wallet at identity index 0 holding `keys`.
fn identity_holding(keys: Vec<NewIdentityKey>) -> Identity {
    fixtures::identity(
        Identifier::from(ALICE),
        keys.into_iter()
            .map(|key| (key.key.id(), key.key))
            .collect(),
    )
}

/// `identity` with `keys` added, as an identity update that carried them leaves it.
fn with_added_keys(identity: &Identity, keys: &[NewIdentityKey]) -> Identity {
    let mut identity = identity.clone();
    for key in keys {
        identity.add_public_key(key.key.clone());
    }
    identity
}

/// A new identity at protocol version 16 registers six keys, none of them a secp256k1 key for
/// ENCRYPTION or DECRYPTION, and they fill its create. The wallet gives it a slot for the
/// classical DashPay pair at the next two key ids, the ENCRYPTION key first, and derives there,
/// from its own seed only, the two keys a create before 16 registers: `ECDSA_SECP256K1`, MEDIUM,
/// bound to DashPay's `contactRequest`, at DIP-9's ECDSA identity path of their key id. Once the
/// identity holds them, nothing is lacking.
#[tokio::test]
async fn should_give_the_slot_of_the_classical_dashpay_keys_a_new_identity_lacks_and_derive_them() {
    let latest = PlatformVersion::latest();
    let six_keys = new_identity_keys(
        &seed(ALICE_PHRASE),
        Network::Testnet,
        0,
        latest.protocol_version,
    )
    .expect("the keys of a new identity");
    assert_eq!(six_keys.keys.len(), 6, "they fill an identity create");
    let alice = identity_holding(six_keys.keys);
    let bob = identity(BOB_PHRASE, BOB);

    let (_manager, alice_wallet) = wallet_proved_at(
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        latest,
        latest.protocol_version,
    )
    .await;
    let iw = alice_wallet.identity();
    assert!(iw
        .identity_needs_classical_dashpay_keys(&alice.id())
        .await
        .expect("the answer"));
    let slot = iw
        .classical_dashpay_key_slot(&alice.id())
        .await
        .expect("an answer")
        .expect("the identity lacks both keys");
    assert_eq!(slot.encryption_key_id, Some(6));
    assert_eq!(slot.decryption_key_id, Some(7));
    assert_eq!(slot.identity_index, 0);
    assert_eq!(slot.identity_id, alice.id());
    assert_eq!(slot.network_version, latest.protocol_version);
    iw.refuse_if_classical_dashpay_keys_cannot_be_added(&slot)
        .expect("Platform admits the pair by identity update at the latest version");

    let derived = iw
        .classical_dashpay_keys_at(&seed(ALICE_PHRASE), &slot)
        .await
        .expect("the wallet's own seed derives them");
    assert_eq!(derived.len(), 2);
    for (key, (key_id, purpose)) in derived
        .iter()
        .zip([(6, Purpose::ENCRYPTION), (7, Purpose::DECRYPTION)])
    {
        assert_eq!(key.key.id(), key_id);
        assert_eq!(key.key.purpose(), purpose);
        assert_eq!(key.key.key_type(), KeyType::ECDSA_SECP256K1);
        assert_eq!(key.key.security_level(), SecurityLevel::MEDIUM);
        assert_eq!(
            key.key.contract_bounds(),
            Some(
                &dpp::identity::contract_bounds::ContractBounds::SingleContractDocumentType {
                    id: dashpay_contract().unwrap().id(),
                    document_type_name: "contactRequest".to_string(),
                }
            )
        );
        assert_eq!(
            key.derivation_path,
            identity_auth_derivation_path_for_type(
                Network::Testnet,
                KeyDerivationType::ECDSA,
                0,
                key_id,
            )
            .unwrap(),
            "the path the wallet derives a contact request's key agreement at"
        );
        assert_eq!(
            key.key.data().as_slice(),
            PublicKey::from_secret_key(&identity_secret_key(ALICE_PHRASE, key_id))
                .serialize()
                .as_slice()
        );
        assert_eq!(
            key.private_key.as_slice(),
            identity_secret_key(ALICE_PHRASE, key_id).to_secret_bytes()
        );
    }

    let refused = iw.classical_dashpay_keys_at(&seed(BOB_PHRASE), &slot).await;
    assert!(
        matches!(
            source_of(&refused),
            Err(PlatformWalletError::SeedMismatch { .. })
        ),
        "{refused:?}"
    );

    // With the pair added the identity sends with the ENCRYPTION key and is sent to at the
    // DECRYPTION key, and lacks nothing
    let with_pair = with_added_keys(&alice, &derived);
    assert_eq!(select_own_encryption_key(&with_pair).unwrap().id(), 6);
    let (_manager, alice_wallet) = wallet_proved_at(
        ALICE_PHRASE,
        &with_pair,
        &[&with_pair, &bob],
        latest,
        latest.protocol_version,
    )
    .await;
    let iw = alice_wallet.identity();
    assert_eq!(
        iw.classical_dashpay_key_slot(&with_pair.id())
            .await
            .expect("an answer"),
        None
    );
    assert!(!iw
        .identity_needs_classical_dashpay_keys(&with_pair.id())
        .await
        .expect("the answer"));
}

/// The pair an identity adds by update is the pair a create before protocol version 16
/// registers: for the classical four keys of a new identity there, the keys the slot derives
/// at ids 4 and 5 are, to the byte, the ones that create appends, with their private keys and
/// paths.
#[tokio::test]
async fn should_derive_the_classical_dashpay_keys_a_create_before_key_exchanges_registers() {
    let latest = PlatformVersion::latest();
    let four = |version: u32| {
        new_identity_keys(&seed(ALICE_PHRASE), Network::Testnet, 0, version)
            .expect("the classical keys of a new identity")
    };
    let (at_create, added) =
        append_classical_dashpay_keys(&seed(ALICE_PHRASE), Network::Testnet, 0, four(15))
            .expect("a create before key exchanges takes the pair");
    assert!(added);
    let alice = identity_holding(four(15).keys);
    let bob = identity(BOB_PHRASE, BOB);

    let (_manager, alice_wallet) = wallet_proved_at(
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        latest,
        latest.protocol_version,
    )
    .await;
    let iw = alice_wallet.identity();
    let slot = iw
        .classical_dashpay_key_slot(&alice.id())
        .await
        .expect("an answer")
        .expect("the identity lacks both keys");
    let derived = iw
        .classical_dashpay_keys_at(&seed(ALICE_PHRASE), &slot)
        .await
        .expect("the wallet's own seed derives them");

    let appended = &at_create.keys[at_create.keys.len() - 2..];
    assert_eq!(derived.len(), appended.len());
    for (derived, appended) in derived.iter().zip(appended) {
        assert_eq!(derived.key, appended.key);
        assert_eq!(derived.private_key, appended.private_key);
        assert_eq!(derived.derivation_path, appended.derivation_path);
    }
}

/// What an identity lacks is what a contact request's send would miss, not a count of keys.
/// One that holds the pair lacks nothing. One that holds only an ENCRYPTION key lacks nothing
/// either: it sends with that key, and requests are encrypted to it where there is no
/// DECRYPTION key. One that holds only a DECRYPTION key cannot send, and is given a slot for
/// the ENCRYPTION key alone. A disabled key counts as absent, and so does one bound to another
/// contract. The answer is the same on a network at protocol version 15.
#[tokio::test]
async fn should_give_a_slot_only_for_the_classical_dashpay_key_a_request_would_miss() {
    let pair = identity(ALICE_PHRASE, ALICE);
    let only_encryption = without_key(&pair, DECRYPTION_KEY_ID);
    let only_decryption = without_key(&pair, ENCRYPTION_KEY_ID);
    let mut disabled_encryption = pair.clone();
    disabled_encryption
        .public_keys_mut()
        .get_mut(&ENCRYPTION_KEY_ID)
        .unwrap()
        .set_disabled_at(BLOCK_TIME_MS);
    let encryption_bound_elsewhere = with_encryption_key_bounds(
        &pair,
        ContractBounds::SingleContract {
            id: Identifier::from([0xCC; 32]),
        },
    );
    let bob = identity(BOB_PHRASE, BOB);
    let latest = PlatformVersion::latest();

    for (platform_version, network_version) in
        [(latest, latest.protocol_version), (classical(), 15)]
    {
        for (held, expected) in [
            (&pair, None),
            (&only_encryption, None),
            (&only_decryption, Some((Some(DECRYPTION_KEY_ID + 1), None))),
            (
                &disabled_encryption,
                Some((Some(DECRYPTION_KEY_ID + 1), None)),
            ),
            (
                &encryption_bound_elsewhere,
                Some((Some(DECRYPTION_KEY_ID + 1), None)),
            ),
        ] {
            let (_manager, alice_wallet) = wallet_proved_at(
                ALICE_PHRASE,
                held,
                &[held, &bob],
                platform_version,
                network_version,
            )
            .await;
            let slot = alice_wallet
                .identity()
                .classical_dashpay_key_slot(&held.id())
                .await
                .expect("an answer");
            assert_eq!(
                slot.as_ref()
                    .map(|slot| (slot.encryption_key_id, slot.decryption_key_id)),
                expected,
                "{network_version}: {held:?}"
            );
            assert_eq!(
                alice_wallet
                    .identity()
                    .identity_needs_classical_dashpay_keys(&held.id())
                    .await
                    .expect("the answer"),
                expected.is_some()
            );
            if let Some(slot) = slot {
                assert_eq!(slot.network_version, network_version);
                let derived = alice_wallet
                    .identity()
                    .classical_dashpay_keys_at(&seed(ALICE_PHRASE), &slot)
                    .await
                    .expect("the wallet's own seed derives it");
                assert_eq!(derived.len(), 1);
                assert_eq!(derived[0].key.purpose(), Purpose::ENCRYPTION);
                assert_eq!(derived[0].key.id(), DECRYPTION_KEY_ID + 1);
            }
        }
    }
}

/// Only the wallet that gave a slot derives keys at it, for the identity and the index it was
/// given for, as for the keys for key exchanges. An identity the wallet does not hold is
/// `IdentityNotFound`, and so is the check for one.
#[tokio::test]
async fn should_derive_classical_dashpay_keys_only_at_a_slot_the_wallet_gave() {
    let alice = without_key(
        &without_key(&identity(ALICE_PHRASE, ALICE), ENCRYPTION_KEY_ID),
        DECRYPTION_KEY_ID,
    );
    let bob = identity(BOB_PHRASE, BOB);
    let latest = PlatformVersion::latest();
    let (_manager, alice_wallet) = wallet_proved_at(
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        latest,
        latest.protocol_version,
    )
    .await;
    let iw = alice_wallet.identity();
    let slot = iw
        .classical_dashpay_key_slot(&alice.id())
        .await
        .expect("an answer")
        .expect("the identity lacks both keys");
    assert_eq!(slot.encryption_key_id, Some(SIGNING_KEY_ID + 1));
    assert_eq!(slot.decryption_key_id, Some(SIGNING_KEY_ID + 2));

    let of_another_identity = ClassicalDashPayKeySlot {
        identity_id: bob.id(),
        ..slot.clone()
    };
    let refused = iw
        .classical_dashpay_keys_at(&seed(ALICE_PHRASE), &of_another_identity)
        .await;
    assert!(
        matches!(
            source_of(&refused),
            Err(PlatformWalletError::IdentityNotFound(id)) if *id == bob.id()
        ),
        "{refused:?}"
    );

    let at_another_index = ClassicalDashPayKeySlot {
        identity_index: slot.identity_index + 1,
        ..slot.clone()
    };
    let refused = iw
        .classical_dashpay_keys_at(&seed(ALICE_PHRASE), &at_another_index)
        .await;
    assert!(
        matches!(
            source_of(&refused),
            Err(PlatformWalletError::KeyDerivation(_))
        ),
        "{refused:?}"
    );

    let (_other_manager, other_wallet) = wallet_proved_at(
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        latest,
        latest.protocol_version,
    )
    .await;
    let refused = other_wallet
        .identity()
        .classical_dashpay_keys_at(&seed(ALICE_PHRASE), &slot)
        .await;
    assert!(
        matches!(
            source_of(&refused),
            Err(PlatformWalletError::KeyDerivation(_))
        ),
        "{refused:?}"
    );

    let not_held = iw.identity_needs_classical_dashpay_keys(&bob.id()).await;
    assert!(
        matches!(
            source_of(&not_held),
            Err(PlatformWalletError::IdentityNotFound(id)) if *id == bob.id()
        ),
        "{not_held:?}"
    );

    // A slot taken at a protocol version this build has no rules for is refused with no seed
    // read: whether Platform takes the keys there is not known
    let at_an_unknown_version = ClassicalDashPayKeySlot {
        network_version: u32::MAX,
        ..slot.clone()
    };
    let refused = iw.refuse_if_classical_dashpay_keys_cannot_be_added(&at_an_unknown_version);
    assert!(
        matches!(
            source_of(&refused),
            Err(PlatformWalletError::NetworkProtocolVersionUnsupported { network, .. })
                if *network == u32::MAX
        ),
        "{refused:?}"
    );
}

/// An identity created at protocol version 16, with the six keys that fill its create, cannot
/// send a contact request on the DashPay of that version. Once it has added the keys the wallet
/// derives at the slot, the same send finds the ENCRYPTION key at its new id, agrees a key with
/// it at the path the wallet derived it at, and signs and broadcasts the request.
#[tokio::test]
async fn should_send_a_public_contact_request_once_the_classical_dashpay_keys_are_added() {
    let latest = PlatformVersion::latest();
    let six_keys = || {
        new_identity_keys(
            &seed(ALICE_PHRASE),
            Network::Testnet,
            0,
            latest.protocol_version,
        )
        .expect("the keys of a new identity")
        .keys
    };
    let without = identity_holding(six_keys());
    let bob = identity(BOB_PHRASE, BOB);
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let signer_holding = |keys: Vec<NewIdentityKey>| {
        let mut inner = simple_signer::signer::SimpleSigner::default();
        for key in keys {
            inner.add_identity_public_key_with_private_key_bytes(key.key, key.private_key.to_vec());
        }
        let signed = Arc::new(AtomicUsize::new(0));
        let counting = CountingSigner {
            inner,
            signed: Arc::clone(&signed),
        };
        (counting, signed)
    };

    let (_manager, alice_wallet) = wallet_proved_at(
        ALICE_PHRASE,
        &without,
        &[&without, &bob],
        latest,
        latest.protocol_version,
    )
    .await;
    let (alice_signer, signed) = signer_holding(six_keys());
    let refused = alice_wallet
        .test_dashpay()
        .send_public(&without, &bob, &alice_signer, &alice_crypto)
        .await;
    assert!(
        matches!(
            source_of(&refused),
            Err(PlatformWalletError::InvalidIdentityData(_))
        ),
        "{refused:?}"
    );
    assert_eq!(signed.load(Ordering::SeqCst), 0);

    let iw = alice_wallet.identity();
    let slot = iw
        .classical_dashpay_key_slot(&without.id())
        .await
        .expect("an answer")
        .expect("the identity lacks both keys");
    let derived = iw
        .classical_dashpay_keys_at(&seed(ALICE_PHRASE), &slot)
        .await
        .expect("the wallet's own seed derives them");

    let alice = with_added_keys(&without, &derived);
    let (_manager, alice_wallet) = alice_on_the_latest_dashpay(&alice, &bob).await;
    expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
    let (alice_signer, signed) = signer_holding(six_keys());
    let sent = alice_wallet
        .test_dashpay()
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await;
    // The mock network answers no broadcast, so a request that was built, signed and sent
    // ends unconfirmed and is kept for the retry
    assert!(
        matches!(&sent, Err(PlatformWalletError::Sdk(error))
            if error.is_state_transition_result_unconfirmed()),
        "{sent:?}"
    );
    assert!(signed.load(Ordering::SeqCst) > 0);
    assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_some());
}

#[tokio::test]
async fn should_sign_a_private_request_with_the_next_key_the_signer_holds() {
    let alice = with_a_second_signing_key(ALICE_PHRASE, &identity(ALICE_PHRASE, ALICE));
    let bob = identity(BOB_PHRASE, BOB);
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let bob_crypto = crypto_for(BOB_PHRASE);
    let alice_signer = FirstSigningKeyUnavailable::new(ALICE_PHRASE, &alice);
    let (_alice_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let kept = Arc::new(Mutex::new(Vec::new()));

    alice_wallet
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &alice_signer,
            &alice_crypto,
            append_entry(&alice_wallet, 0, vec![], &kept),
        )
        .await
        .unwrap();

    assert_eq!(
        alice_signer.asked(),
        vec![SIGNING_KEY_ID, SECOND_SIGNING_KEY_ID]
    );
    let entries = kept.lock().unwrap().clone();
    assert_eq!(entries.len(), 1);
    let (_bob_manager, bob_wallet) =
        wallet(BOB_PHRASE, &bob, &[&alice, &bob], vec![entries[0].to_vec()]).await;
    bob_wallet.test_dashpay().scan_four(&bob_crypto).await;
    managed(&bob_wallet, BOB, |managed| {
        assert!(managed.dashpay().incoming_request(&alice.id()).is_some());
    })
    .await;
}

#[tokio::test]
async fn should_publish_contact_info_with_the_next_key_the_signer_holds() {
    publish_contact_info_as(identity(ALICE_PHRASE, ALICE)).await;
}

/// `contactInfo` is encrypted to the identity itself, so its root key is not held to the bounds
/// a contact request holds its keys to: an identity whose only ENCRYPTION key is bound to
/// `contactInfo`, which no contact request may use, still publishes it.
#[tokio::test]
async fn should_publish_contact_info_with_an_encryption_key_no_contact_request_may_use() {
    let alice = with_encryption_key_bounds(
        &identity(ALICE_PHRASE, ALICE),
        ContractBounds::SingleContractDocumentType {
            id: dashpay_contract().unwrap().id(),
            document_type_name: "contactInfo".to_string(),
        },
    );
    assert!(select_own_encryption_key(&alice).is_err());
    publish_contact_info_as(alice).await;
}

/// `identity` with its ENCRYPTION key bound to `bounds`.
fn with_encryption_key_bounds(identity: &Identity, bounds: ContractBounds) -> Identity {
    let mut identity = identity.clone();
    let key = identity.public_keys_mut().get_mut(&ENCRYPTION_KEY_ID);
    let Some(IdentityPublicKey::V0(key)) = key else {
        panic!("the fixture builds version 0 keys, got {key:?}");
    };
    key.contract_bounds = Some(bounds);
    identity
}

async fn publish_contact_info_as(alice: Identity) {
    let alice = with_a_second_signing_key(ALICE_PHRASE, &alice);
    let bob = identity(BOB_PHRASE, BOB);
    let carol = identity(CAROL_PHRASE, CAROL);
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let alice_signer = FirstSigningKeyUnavailable::new(ALICE_PHRASE, &alice);
    let (_manager, alice_wallet) =
        wallet(ALICE_PHRASE, &alice, &[&alice, &bob, &carol], vec![]).await;
    // Two established contacts: DIP-15 publishes contactInfo only from two on.
    {
        let iw = alice_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let managed = wm
            .info_mut(&alice_wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap();
        let request = |sender: &Identity, recipient: &Identity| {
            ContactRequest::new(
                sender.id(),
                recipient.id(),
                ENCRYPTION_KEY_ID,
                DECRYPTION_KEY_ID,
                0,
                vec![7u8; 96],
                100,
                BLOCK_TIME_MS,
            )
        };
        for contact in [&bob, &carol] {
            managed.add_established_contact(EstablishedContact::new(
                contact.id(),
                request(&alice, contact),
                request(contact, &alice),
            ));
        }
    }
    let mut sdk = (*alice_wallet.identity().core.sdk).clone();
    sdk.mock()
        .expect_fetch_many::<Identifier, Document, _, Documents>(
            contact_info_docs_query(&alice.id(), None).unwrap(),
            Some(Documents::new()),
        )
        .await
        .unwrap();
    expect_dashpay_nonce(&alice_wallet, &alice, 3).await;

    let published = alice_wallet
        .test_dashpay()
        .set_contact_info_with_external_signer(
            &alice.id(),
            &bob.id(),
            Some("Bob".to_string()),
            None,
            false,
            &alice_signer,
            &alice_crypto,
        )
        .await;

    assert_eq!(
        alice_signer.asked(),
        vec![SIGNING_KEY_ID, SECOND_SIGNING_KEY_ID],
        "one refused signature, then one signature: {published:?}"
    );
    assert!(
        format!("{published:?}").contains("BroadcastStateTransitionRequest"),
        "expected the mock's refusal of the one broadcast, got {published:?}"
    );
    assert_eq!(
        published.unwrap_err().payment_delivery(),
        crate::PaymentDelivery::MaybeSent,
        "a signed save may have reached Platform"
    );
}

/// The privateData plaintext of a stored contactInfo document listing `accepted_accounts`.
fn stored_contact_info(accepted_accounts: Vec<u32>) -> Vec<u8> {
    encode_private_data(&ContactInfoPrivateData {
        alias_name: Some("Bobby".to_string()),
        note: None,
        display_hidden: false,
        accepted_accounts,
    })
}

/// Alice, with Bob and Carol established (DIP-15 publishes contactInfo only from two
/// contacts on), saves a note for Bob. With `stored_plaintext` she already holds a
/// contactInfo document for Bob whose privateData seals it. Locally she holds the alias
/// "Bobby" for him, hidden. Returns the save's result, every privateData plaintext the save
/// sealed for publishing, and the alias, note and hidden flag she holds locally for Bob
/// afterwards.
async fn save_contact_info_for_bob(
    stored_plaintext: Option<Vec<u8>>,
) -> (
    Result<Written<ContactInfoPublishOutcome>, PlatformWalletError>,
    Vec<Vec<u8>>,
    (Option<String>, Option<String>, bool),
) {
    let (_manager, alice_wallet) = alice_with_contact_info_for_bob(stored_plaintext).await;
    let alice = identity(ALICE_PHRASE, ALICE);
    let bob = identity(BOB_PHRASE, BOB);
    let alice_crypto = HookedCrypto::new(ALICE_PHRASE);

    // The mock answers no broadcast, so a save that seals ends in an error.
    let result = alice_wallet
        .identity()
        .dashpay()
        .set_contact_info_with_external_signer(
            &alice.id(),
            &bob.id(),
            Some("Bob".to_string()),
            Some("met at the conference".to_string()),
            false,
            &signer(ALICE_PHRASE, &alice),
            &alice_crypto,
        )
        .await;

    let sealed = alice_crypto.sealed.lock().expect("sealed").clone();
    (result, sealed, bob_held_by(&alice_wallet).await)
}

/// The alias, note and hidden flag Alice's wallet holds for Bob.
async fn bob_held_by(alice_wallet: &PlatformWallet) -> (Option<String>, Option<String>, bool) {
    managed(alice_wallet, ALICE, |managed| {
        let bob = &managed.dashpay().established_contacts()[&Identifier::from(BOB)];
        (bob.alias.clone(), bob.note.clone(), bob.is_hidden)
    })
    .await
}

/// Alice's wallet as [`save_contact_info_for_bob`] describes it, before the save.
async fn alice_with_contact_info_for_bob(
    stored_plaintext: Option<Vec<u8>>,
) -> (PlatformWalletManager<NoPersistence>, Arc<PlatformWallet>) {
    alice_with_contact_infos_for_bob(stored_plaintext.into_iter().collect(), false).await
}

/// [`alice_with_contact_info_for_bob`] with one stored contactInfo document for Bob per
/// plaintext, oldest first: the read answers them in that (`$updatedAt`) order. With
/// `then_unusable`, a newest document follows whose root key index is out of the hardened
/// range, so no key path can be built for it.
async fn alice_with_contact_infos_for_bob(
    stored_plaintexts: Vec<Vec<u8>>,
    then_unusable: bool,
) -> (PlatformWalletManager<NoPersistence>, Arc<PlatformWallet>) {
    use dash_sdk::query_types::Documents;

    let alice = identity(ALICE_PHRASE, ALICE);
    let bob = identity(BOB_PHRASE, BOB);
    let carol = identity(CAROL_PHRASE, CAROL);
    let alice_crypto = HookedCrypto::new(ALICE_PHRASE);
    let (manager, alice_wallet) =
        wallet(ALICE_PHRASE, &alice, &[&alice, &bob, &carol], vec![]).await;
    {
        let iw = alice_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&alice_wallet.wallet_id())
            .expect("wallet info")
            .identity_manager
            .managed_identity_mut(&alice.id())
            .expect("alice");
        let request = |sender: &Identity, recipient: &Identity| {
            ContactRequest::new(
                sender.id(),
                recipient.id(),
                ENCRYPTION_KEY_ID,
                DECRYPTION_KEY_ID,
                0,
                vec![7u8; 96],
                100,
                BLOCK_TIME_MS,
            )
        };
        for contact in [&bob, &carol] {
            let mut established = EstablishedContact::new(
                contact.id(),
                request(&alice, contact),
                request(contact, &alice),
            );
            if contact.id() == bob.id() {
                established.alias = Some("Bobby".to_string());
                established.is_hidden = true;
            }
            managed.add_established_contact(established);
        }
    }
    let mut stored = Documents::new();
    for (slot, plaintext) in (0u8..).zip(stored_plaintexts) {
        let root_path = identity_auth_derivation_path_for_type(
            Network::Testnet,
            key_wallet::bip32::KeyDerivationType::ECDSA,
            0,
            ENCRYPTION_KEY_ID,
        )
        .expect("the root path");
        let sealed = alice_crypto
            .inner
            .contact_info_seal(
                &root_path,
                u32::from(slot),
                &bob.id().to_buffer(),
                &plaintext,
                &[9u8; 16],
            )
            .await
            .expect("the stored document seals");
        let doc_id = Identifier::from([0xD0 + slot; 32]);
        stored.insert(
            doc_id,
            Some(Document::V0(DocumentV0 {
                id: doc_id,
                owner_id: alice.id(),
                properties: [
                    (
                        "encToUserId".to_string(),
                        Value::Bytes32(sealed.enc_to_user_id),
                    ),
                    (
                        "rootEncryptionKeyIndex".to_string(),
                        Value::U32(ENCRYPTION_KEY_ID),
                    ),
                    (
                        "derivationEncryptionKeyIndex".to_string(),
                        Value::U32(u32::from(slot)),
                    ),
                    ("privateData".to_string(), Value::Bytes(sealed.private_data)),
                ]
                .into(),
                revision: Some(1),
                ..Default::default()
            })),
        );
    }
    if then_unusable {
        let doc_id = Identifier::from([0xDF; 32]);
        stored.insert(
            doc_id,
            Some(Document::V0(DocumentV0 {
                id: doc_id,
                owner_id: alice.id(),
                properties: [
                    ("encToUserId".to_string(), Value::Bytes32([0x11; 32])),
                    ("rootEncryptionKeyIndex".to_string(), Value::U32(1 << 31)),
                    ("derivationEncryptionKeyIndex".to_string(), Value::U32(0)),
                    ("privateData".to_string(), Value::Bytes(vec![0x22; 64])),
                ]
                .into(),
                revision: Some(1),
                ..Default::default()
            })),
        );
    }
    let mut sdk = (*alice_wallet.identity().core.sdk).clone();
    sdk.mock()
        .expect_fetch_many::<Identifier, Document, _, Documents>(
            contact_info_docs_query(&alice.id(), None).expect("the query"),
            Some(stored),
        )
        .await
        .expect("the contactInfo read");
    (manager, alice_wallet)
}

/// An identity with no HD slot in the wallet (watch-only) cannot publish: the save stores the
/// edit locally, seals nothing, and says it skipped the document.
#[tokio::test]
async fn should_store_a_watch_only_contact_info_save_locally() {
    let (_manager, alice_wallet) = alice_with_contact_info_for_bob(None).await;
    let alice = identity(ALICE_PHRASE, ALICE);
    let bob = identity(BOB_PHRASE, BOB);
    {
        let iw = alice_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&alice_wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&alice.id())
            .expect("alice")
            .identity_index = None;
    }
    let alice_crypto = HookedCrypto::new(ALICE_PHRASE);

    let outcome = alice_wallet
        .test_dashpay()
        .set_contact_info_with_external_signer(
            &alice.id(),
            &bob.id(),
            Some("Bob".to_string()),
            Some("met at the conference".to_string()),
            false,
            &signer(ALICE_PHRASE, &alice),
            &alice_crypto,
        )
        .await;

    // Nothing was published, so the evidence has no step.
    assert_eq!(
        outcome.unwrap(),
        Written {
            value: ContactInfoPublishOutcome::SkippedWatchOnly,
            evidence: WriteEvidence::none(),
        }
    );
    assert!(alice_crypto.sealed.lock().expect("sealed").is_empty());
    assert_eq!(
        bob_held_by(&alice_wallet).await,
        (
            Some("Bob".to_string()),
            Some("met at the conference".to_string()),
            false
        )
    );
}

/// Alice, whose identity `change` alters first, saves a note for Bob. Returns the refusal, once
/// it is known that nothing was sealed and that the details Alice holds for Bob stayed as they
/// were.
async fn contact_info_save_refused_after(
    change: impl FnOnce(&mut Identity),
) -> PlatformWalletError {
    let (_manager, alice_wallet) = alice_with_contact_info_for_bob(None).await;
    let alice = identity(ALICE_PHRASE, ALICE);
    {
        let iw = alice_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let managed = wm
            .info_mut(&alice_wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&alice.id())
            .expect("alice");
        change(&mut managed.identity);
    }
    let alice_crypto = HookedCrypto::new(ALICE_PHRASE);

    let refusal = alice_wallet
        .test_dashpay()
        .set_contact_info_with_external_signer(
            &alice.id(),
            &Identifier::from(BOB),
            Some("Bob".to_string()),
            None,
            false,
            &signer(ALICE_PHRASE, &alice),
            &alice_crypto,
        )
        .await
        .expect_err("the save is refused");

    assert!(alice_crypto.sealed.lock().expect("sealed").is_empty());
    assert_eq!(
        bob_held_by(&alice_wallet).await,
        (Some("Bobby".to_string()), None, true)
    );
    refusal
}

#[tokio::test]
async fn should_report_a_contact_info_save_without_a_signing_key_as_not_sent() {
    let refusal = contact_info_save_refused_after(|alice| {
        alice.public_keys_mut().remove(&SIGNING_KEY_ID);
    })
    .await;

    assert_matches!(
        &refusal,
        PlatformWalletError::NoUsableSigningKey { identity_id, .. }
            if *identity_id == Identifier::from(ALICE)
    );
    assert_eq!(refusal.payment_delivery(), crate::PaymentDelivery::NotSent);
}

#[tokio::test]
async fn should_report_a_contact_info_save_without_an_encryption_key_as_not_sent() {
    let refusal = contact_info_save_refused_after(|alice| {
        alice.public_keys_mut().remove(&ENCRYPTION_KEY_ID);
    })
    .await;

    assert_matches!(
        refusal.dispatched_source(),
        PlatformWalletError::InvalidIdentityData(message) if message.contains("encryption key")
    );
    assert_eq!(refusal.payment_delivery(), crate::PaymentDelivery::NotSent);
}

/// The document to write is known when sealing fails, so the edit is kept locally.
#[tokio::test]
async fn should_report_a_contact_info_save_that_cannot_be_sealed_as_not_sent_and_keep_the_edit() {
    let (_manager, alice_wallet) = alice_with_contact_info_for_bob(None).await;
    let alice = identity(ALICE_PHRASE, ALICE);
    let alice_crypto = HookedCrypto::new(ALICE_PHRASE);
    alice_crypto
        .refuses_contact_info_seal
        .store(true, Ordering::SeqCst);

    let refusal = alice_wallet
        .test_dashpay()
        .set_contact_info_with_external_signer(
            &alice.id(),
            &Identifier::from(BOB),
            Some("Bob".to_string()),
            None,
            false,
            &signer(ALICE_PHRASE, &alice),
            &alice_crypto,
        )
        .await
        .expect_err("sealing fails");

    assert_matches!(
        refusal.dispatched_source(),
        PlatformWalletError::KeyDerivation(_)
    );
    assert_eq!(refusal.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert_eq!(
        bob_held_by(&alice_wallet).await,
        (Some("Bob".to_string()), None, false)
    );
}

/// A save that started first and is still reading the stored document holds back a later
/// one: the later edit is stored after it, so the wallet ends with the later edit, the one
/// Platform takes last.
#[tokio::test]
async fn should_store_overlapping_contact_info_saves_in_the_order_they_started() {
    let (_manager, alice_wallet) =
        alice_with_contact_info_for_bob(Some(stored_contact_info(vec![3]))).await;
    let alice = identity(ALICE_PHRASE, ALICE);
    let bob = identity(BOB_PHRASE, BOB);
    let alice_signer = signer(ALICE_PHRASE, &alice);
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let mut first_crypto = HookedCrypto::new(ALICE_PHRASE);
    first_crypto.before_contact_info_open =
        Some(pause_on_call(1, Arc::clone(&reached), Arc::clone(&release)));
    let second_crypto = HookedCrypto::new(ALICE_PHRASE);
    let (alice_id, bob_id) = (alice.id(), bob.id());
    let view = alice_wallet.test_dashpay();
    let save = |note: &str, crypto| {
        view.set_contact_info_with_external_signer(
            &alice_id,
            &bob_id,
            Some("Bob".to_string()),
            Some(note.to_string()),
            false,
            &alice_signer,
            crypto,
        )
    };

    let first = async {
        let first = save("first", &first_crypto).await;
        // The turn lasts through the first save's publish: the second has sealed nothing yet.
        assert!(
            second_crypto.sealed.lock().expect("sealed").is_empty(),
            "the second save sealed before the first finished publishing"
        );
        first
    };
    let second = async {
        reached.notified().await;
        let second = save("second", &second_crypto);
        tokio::pin!(second);
        // The first save is paused before it stores anything: the second must wait for it.
        let early = tokio::time::timeout(std::time::Duration::from_millis(200), &mut second).await;
        assert!(
            early.is_err(),
            "the second save ran while the first held its turn"
        );
        assert!(second_crypto.sealed.lock().expect("sealed").is_empty());
        release.notify_one();
        second.await
    };
    // Bounded: a first save that returns before opening the document never releases the second.
    let (_, _) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(first, second)
    })
    .await
    .expect("both contact-info saves should complete");

    assert_eq!(
        bob_held_by(&alice_wallet).await,
        (Some("Bob".to_string()), Some("second".to_string()), false)
    );
    assert_eq!(first_crypto.sealed.lock().expect("sealed").len(), 1);
    assert_eq!(second_crypto.sealed.lock().expect("sealed").len(), 1);
}

/// [`save_contact_info_for_bob`], returning the one privateData it sealed, decoded.
async fn contact_info_saved_for_bob(stored_plaintext: Option<Vec<u8>>) -> ContactInfoPrivateData {
    let (_, sealed, local) = save_contact_info_for_bob(stored_plaintext).await;
    assert_eq!(sealed.len(), 1, "one contactInfo payload sealed");
    assert_eq!(
        local,
        (
            Some("Bob".to_string()),
            Some("met at the conference".to_string()),
            false
        ),
        "a save that reaches the broadcast keeps the edit locally"
    );
    decode_private_data(&sealed[0]).expect("the sealed payload decodes")
}

/// Saving a contact's alias and note over a contactInfo document another client wrote
/// keeps the accounts that document accepted (#5657).
#[tokio::test]
async fn should_keep_stored_accepted_accounts_when_updating_contact_info() {
    let saved = contact_info_saved_for_bob(Some(stored_contact_info(vec![3, 7]))).await;

    assert_eq!(saved.alias_name.as_deref(), Some("Bob"));
    assert_eq!(saved.note.as_deref(), Some("met at the conference"));
    assert_eq!(saved.accepted_accounts, vec![3, 7]);
}

/// The first contactInfo document for a contact accepts no accounts.
#[tokio::test]
async fn should_write_no_accepted_accounts_on_a_new_contact_info() {
    let saved = contact_info_saved_for_bob(None).await;

    assert_eq!(saved.alias_name.as_deref(), Some("Bob"));
    assert!(saved.accepted_accounts.is_empty());
}

/// A stored contactInfo document accepting no accounts is replaced by one accepting none.
#[tokio::test]
async fn should_keep_an_empty_stored_contact_info_accepted_accounts_list_empty() {
    let saved = contact_info_saved_for_bob(Some(stored_contact_info(vec![]))).await;

    assert_eq!(saved.note.as_deref(), Some("met at the conference"));
    assert!(saved.accepted_accounts.is_empty());
}

/// The v0 fields of a stored contactInfo privateData (alias "Bobby", no note, not hidden,
/// no accounts) under the 32-bit `version`, with nothing after them.
fn contact_info_fields(version: u32) -> Vec<u8> {
    let mut plaintext = version.to_le_bytes().to_vec();
    plaintext.extend_from_slice(b"\x05Bobby\x00\x00\x00");
    plaintext
}

/// Alice's save for Bob over a stored contactInfo whose privateData is `stored` refuses,
/// for `reason`, before sealing or storing anything: the document on Platform and the
/// details Alice holds for Bob stay as they were.
async fn assert_contact_info_save_refused(stored: Vec<u8>, reason: UnreadableContactInfo) {
    let (result, sealed, local) = save_contact_info_for_bob(Some(stored)).await;

    assert!(sealed.is_empty(), "nothing sealed: {result:?}");
    assert!(
        matches!(
            &result,
            Err(PlatformWalletError::ContactInfoNotFullyReadable { contact_id, reason: got })
                if *contact_id == Identifier::from(BOB) && *got == reason
        ),
        "{result:?}"
    );
    assert_eq!(local, (Some("Bobby".to_string()), None, true));
}

/// A stored contactInfo of a newer major format version is not replaced.
#[tokio::test]
async fn should_refuse_to_replace_a_contact_info_of_a_newer_major_version() {
    let mut stored = contact_info_fields(1 << 16);
    stored.resize(32, 0);
    assert!(decode_private_data(&stored).is_err());

    assert_contact_info_save_refused(
        stored,
        UnreadableContactInfo::UnsupportedVersion { major: 1, minor: 0 },
    )
    .await;
}

/// A stored contactInfo of a newer minor version, whose extra field this codec would skip,
/// is not replaced.
#[tokio::test]
async fn should_refuse_to_replace_a_contact_info_of_a_newer_minor_version() {
    let mut stored = contact_info_fields(1);
    stored.extend_from_slice(&42u32.to_le_bytes());

    assert_contact_info_save_refused(
        stored,
        UnreadableContactInfo::UnsupportedVersion { major: 0, minor: 1 },
    )
    .await;
}

/// A stored v0 contactInfo carrying data after its fields that is not padding is not
/// replaced.
#[tokio::test]
async fn should_refuse_to_replace_a_contact_info_with_unknown_trailing_data() {
    let mut stored = contact_info_fields(0);
    stored.extend_from_slice(&[0xAB; 8]);

    assert_contact_info_save_refused(
        stored,
        UnreadableContactInfo::UnknownTrailingData { len: 8 },
    )
    .await;
}

/// A stored contactInfo whose 253-byte nickname has the one-byte length older Dash Evo Tool
/// versions wrote, which CompactSize reads as a marker, is not replaced.
#[tokio::test]
async fn should_refuse_to_replace_a_contact_info_with_a_one_byte_long_length() {
    let mut stored = 0u32.to_le_bytes().to_vec();
    stored.push(253);
    stored.extend_from_slice(&[b'a'; 253]);
    stored.extend_from_slice(&[0, 0, 0]);

    assert_contact_info_save_refused(stored, UnreadableContactInfo::Malformed).await;
}

/// A stored v0 contactInfo zero-padded past this codec's own padding is read in full and
/// replaced: DIP-15 v0 defines nothing after its fields, so zeros hide no data.
#[tokio::test]
async fn should_replace_a_contact_info_with_long_zero_padding() {
    let mut stored = contact_info_fields(0);
    stored.extend_from_slice(&[0; 40]);

    let saved = contact_info_saved_for_bob(Some(stored)).await;

    assert_eq!(saved.alias_name.as_deref(), Some("Bob"));
}

/// A stored v0 contactInfo whose zero padding ends in a non-zero byte is not replaced.
#[tokio::test]
async fn should_refuse_to_replace_a_contact_info_with_a_non_zero_byte_after_zeros() {
    let mut stored = contact_info_fields(0);
    stored.extend_from_slice(&[0; 40]);
    stored.push(1);

    assert_contact_info_save_refused(
        stored,
        UnreadableContactInfo::UnknownTrailingData { len: 41 },
    )
    .await;
}

/// A stored 16-byte contactInfo whose bytes after its fields start non-zero is not the older
/// Dash Evo Tool padding, which starts with a zero byte, and is not replaced.
#[tokio::test]
async fn should_refuse_to_replace_a_16_byte_contact_info_whose_padding_starts_non_zero() {
    let mut stored = contact_info_fields(0);
    stored.extend_from_slice(&[0x11, 0x00, 0x00]);
    assert_eq!(stored.len(), 16);

    assert_contact_info_save_refused(
        stored,
        UnreadableContactInfo::UnknownTrailingData { len: 3 },
    )
    .await;
}

/// A stored contactInfo of a newer minor version is not replaced even when the bytes after
/// the v0 fields are all zero: in that version they may be a field.
#[tokio::test]
async fn should_refuse_to_replace_a_zero_padded_contact_info_of_a_newer_minor_version() {
    let mut stored = contact_info_fields(1);
    stored.extend_from_slice(&[0; 4]);

    assert_contact_info_save_refused(
        stored,
        UnreadableContactInfo::UnsupportedVersion { major: 0, minor: 1 },
    )
    .await;
}

/// Alice saves a note for Bob over the stored contactInfo documents `stored`, oldest first.
/// Returns the save's result and every privateData plaintext it sealed.
async fn save_over_contact_infos_for_bob(
    stored: Vec<Vec<u8>>,
    then_unusable: bool,
) -> (
    Result<Written<ContactInfoPublishOutcome>, PlatformWalletError>,
    Vec<Vec<u8>>,
) {
    let (_manager, alice_wallet) = alice_with_contact_infos_for_bob(stored, then_unusable).await;
    let alice = identity(ALICE_PHRASE, ALICE);
    let alice_crypto = HookedCrypto::new(ALICE_PHRASE);
    let result = alice_wallet
        .test_dashpay()
        .set_contact_info_with_external_signer(
            &alice.id(),
            &Identifier::from(BOB),
            Some("Bob".to_string()),
            None,
            false,
            &signer(ALICE_PHRASE, &alice),
            &alice_crypto,
        )
        .await;
    let sealed = alice_crypto.sealed.lock().expect("sealed").clone();
    (result, sealed)
}

/// Of two stored documents for Bob, the save reads and replaces the newer, the one sync
/// shows: an older one this wallet cannot read does not stop it, and the accounts kept are
/// the newer one's.
#[tokio::test]
async fn should_replace_the_newest_contact_info_over_an_older_unreadable_one() {
    let mut older = contact_info_fields(1 << 16);
    older.resize(32, 0);

    let (_, sealed) =
        save_over_contact_infos_for_bob(vec![older, stored_contact_info(vec![5])], false).await;

    assert_eq!(sealed.len(), 1, "one contactInfo payload sealed");
    let saved = decode_private_data(&sealed[0]).expect("the sealed payload decodes");
    assert_eq!(saved.alias_name.as_deref(), Some("Bob"));
    assert_eq!(saved.accepted_accounts, vec![5]);
}

/// A stored document whose key path cannot be built, after Bob's, is skipped: the save still
/// replaces Bob's document and keeps its accounts.
#[tokio::test]
async fn should_skip_a_contact_info_whose_key_path_cannot_be_built() {
    let (_, sealed) =
        save_over_contact_infos_for_bob(vec![stored_contact_info(vec![5])], true).await;

    assert_eq!(sealed.len(), 1, "one contactInfo payload sealed");
    let saved = decode_private_data(&sealed[0]).expect("the sealed payload decodes");
    assert_eq!(saved.accepted_accounts, vec![5]);
}

/// Of two stored documents for Bob, a newer one this wallet cannot read is refused even
/// though an older one reads in full: the newer one is what a replacement would drop.
#[tokio::test]
async fn should_refuse_a_newest_unreadable_contact_info_over_an_older_readable_one() {
    let mut newer = contact_info_fields(1 << 16);
    newer.resize(32, 0);

    let (result, sealed) =
        save_over_contact_infos_for_bob(vec![stored_contact_info(vec![5]), newer], false).await;

    assert!(sealed.is_empty(), "nothing sealed: {result:?}");
    assert_matches!(
        result,
        Err(PlatformWalletError::ContactInfoNotFullyReadable {
            reason: UnreadableContactInfo::UnsupportedVersion { major: 1, minor: 0 },
            ..
        })
    );
}

/// A stored contactInfo padded the way older Dash Evo Tool versions padded (a zero byte,
/// then any bytes, to 16 in all) is read in full and replaced.
#[tokio::test]
async fn should_replace_a_contact_info_with_legacy_padding() {
    let mut stored = contact_info_fields(0);
    stored.extend_from_slice(&[0x00, 0x11, 0x22]);
    assert_eq!(stored.len(), 16);

    let saved = contact_info_saved_for_bob(Some(stored)).await;

    assert_eq!(saved.alias_name.as_deref(), Some("Bob"));
}

/// When the kept accounts would take the replacement past the contract's privateData cap,
/// the save refuses with the size error and seals nothing, rather than dropping them, and
/// stores nothing locally: the alias, note and hidden flag are the ones from before the save.
#[tokio::test]
async fn should_refuse_a_contact_info_save_when_kept_accounts_exceed_the_private_data_cap() {
    let (result, sealed, local) =
        save_contact_info_for_bob(Some(stored_contact_info(vec![1; 500]))).await;

    let refusal = result.expect_err("the save is refused");
    assert!(
        refusal
            .to_string()
            .contains("exceed the contract's 2048-byte cap"),
        "{refusal:?}"
    );
    assert_eq!(refusal.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert!(sealed.is_empty(), "nothing sealed");
    assert_eq!(local, (Some("Bobby".to_string()), None, true));
}

/// With one established contact DIP-15 defers the document, and the save stores the edit
/// locally without reading Platform.
#[tokio::test]
async fn should_store_a_deferred_contact_info_save_locally() {
    let alice = identity(ALICE_PHRASE, ALICE);
    let bob = identity(BOB_PHRASE, BOB);
    let (_manager, alice_wallet) = wallet(ALICE_PHRASE, &alice, &[&alice, &bob], vec![]).await;
    {
        let iw = alice_wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        let request = |sender: &Identity, recipient: &Identity| {
            ContactRequest::new(
                sender.id(),
                recipient.id(),
                ENCRYPTION_KEY_ID,
                DECRYPTION_KEY_ID,
                0,
                vec![7u8; 96],
                100,
                BLOCK_TIME_MS,
            )
        };
        wm.info_mut(&alice_wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&alice.id())
            .expect("alice")
            .add_established_contact(EstablishedContact::new(
                bob.id(),
                request(&alice, &bob),
                request(&bob, &alice),
            ));
    }

    let outcome = alice_wallet
        .identity()
        .dashpay()
        .set_contact_info_with_external_signer(
            &alice.id(),
            &bob.id(),
            Some("Bob".to_string()),
            None,
            true,
            &signer(ALICE_PHRASE, &alice),
            &HookedCrypto::new(ALICE_PHRASE),
        )
        .await;

    // Nothing was published, so the evidence has no step.
    assert_eq!(
        outcome.unwrap(),
        Written {
            value: ContactInfoPublishOutcome::DeferredUntilTwoContacts,
            evidence: WriteEvidence::none(),
        }
    );
    managed(&alice_wallet, ALICE, |managed| {
        let bob = &managed.dashpay().established_contacts()[&bob.id()];
        assert_eq!(
            (bob.alias.as_deref(), bob.note.as_deref(), bob.is_hidden),
            (Some("Bob"), None, true)
        );
    })
    .await;
}

#[tokio::test]
async fn should_not_choose_a_key_disabled_while_the_first_was_refused() {
    let alice = with_a_second_signing_key(ALICE_PHRASE, &identity(ALICE_PHRASE, ALICE));
    let bob = identity(BOB_PHRASE, BOB);
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let refused = |result: &WalletResult<ContactRequestOutcome>| {
        format!("{result:?}").contains(crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX)
    };

    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
    let signer = FirstSigningKeyUnavailable::disabling(
        ALICE_PHRASE,
        &alice,
        &alice_wallet,
        SECOND_SIGNING_KEY_ID,
    );
    let public = alice_wallet
        .test_dashpay()
        .send_contact_request_with_external_signer(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &signer,
            &alice_crypto,
        )
        .await
        .map(|sent| sent.value);
    assert!(refused(&public), "{public:?}");
    assert_eq!(signer.asked(), vec![SIGNING_KEY_ID]);
    assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());

    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let signer = FirstSigningKeyUnavailable::disabling(
        ALICE_PHRASE,
        &alice,
        &alice_wallet,
        SECOND_SIGNING_KEY_ID,
    );
    let kept = Arc::new(Mutex::new(Vec::new()));
    let private = alice_wallet
        .test_dashpay()
        .send_private_contact_request(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &signer,
            &alice_crypto,
            append_entry(&alice_wallet, 0, vec![], &kept),
        )
        .await
        .map(|sent| sent.value);
    assert!(refused(&private), "{private:?}");
    assert_eq!(signer.asked(), vec![SIGNING_KEY_ID]);
    assert!(kept.lock().unwrap().is_empty());
}

#[tokio::test]
async fn should_not_choose_a_key_of_a_wallet_imported_again_while_the_first_was_refused() {
    let alice = with_a_second_signing_key(ALICE_PHRASE, &identity(ALICE_PHRASE, ALICE));
    let bob = identity(BOB_PHRASE, BOB);
    let alice_crypto = crypto_for(ALICE_PHRASE);

    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
    let signer = FirstSigningKeyUnavailable::replacing(ALICE_PHRASE, &alice, &alice_wallet);
    let public = alice_wallet
        .test_dashpay()
        .send_contact_request_with_external_signer(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &signer,
            &alice_crypto,
        )
        .await;
    assert!(public.is_err(), "{public:?}");
    assert_eq!(signer.asked(), vec![SIGNING_KEY_ID], "{public:?}");
    assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());

    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let signer = FirstSigningKeyUnavailable::replacing(ALICE_PHRASE, &alice, &alice_wallet);
    let kept = Arc::new(Mutex::new(Vec::new()));
    let private = alice_wallet
        .test_dashpay()
        .send_private_contact_request(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &signer,
            &alice_crypto,
            append_entry(&alice_wallet, 0, vec![], &kept),
        )
        .await;
    assert!(private.is_err(), "{private:?}");
    assert_eq!(signer.asked(), vec![SIGNING_KEY_ID], "{private:?}");
    assert!(kept.lock().unwrap().is_empty());
}

/// The latest DashPay with `contactRequest` and `privateContactRequest` closed to new ones
/// (`creationRestrictionMode` 2, nobody creates). No DashPay closes them yet: protocol version
/// 16 keeps both open while they are the only requests that carry a key Core pays. This is the
/// contract of a later network that closes them.
fn dashpay_closing_the_older_request_types() -> DataContract {
    let platform_version = PlatformVersion::latest();
    let mut contract = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::Dashpay,
        platform_version,
    )
    .unwrap();
    for name in ["contactRequest", PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME] {
        let mut schema = (*contract
            .document_schemas()
            .get(name)
            .expect("DashPay has the type"))
        .clone();
        schema
            .set_value("creationRestrictionMode", Value::U8(2))
            .unwrap();
        contract
            .set_document_schema(name, schema, true, &mut vec![], platform_version)
            .unwrap();
    }
    contract
}

/// Alice's wallet on a network whose DashPay closes the two older contact request types
/// ([`dashpay_closing_the_older_request_types`]), with Bob known to it.
async fn alice_where_dashpay_closes_the_older_types(
    alice: &Identity,
    bob: &Identity,
) -> (PlatformWalletManager<NoPersistence>, Arc<PlatformWallet>) {
    let sdk = dashpay_sdk_serving(
        dashpay_closing_the_older_request_types(),
        &[alice, bob],
        vec![],
        PlatformVersion::latest(),
        None,
    )
    .await;
    wallet_with_sdk(sdk, Arc::new(NoPersistence), ALICE_PHRASE, alice).await
}

fn counting_signer(phrase: &str, identity: &Identity) -> (CountingSigner, Arc<AtomicUsize>) {
    let signed = Arc::new(AtomicUsize::new(0));
    let counting = CountingSigner {
        inner: signer(phrase, identity),
        signed: Arc::clone(&signed),
    };
    (counting, signed)
}

fn assert_closed_to_new_documents<T: std::fmt::Debug>(sent: &WalletResult<T>, document_type: &str) {
    let error = sent.as_ref().expect_err("a closed type takes no request");
    assert_matches!(
        error,
        PlatformWalletError::DocumentTypeClosedToNewDocuments {
            contract_id,
            document_type_name,
        } if *contract_id == dashpay_contract().unwrap().id()
            && document_type_name == document_type,
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
}

/// Alice's wallet on a network whose DashPay is the latest one, with Bob known to it.
async fn alice_on_the_latest_dashpay(
    alice: &Identity,
    bob: &Identity,
) -> (PlatformWalletManager<NoPersistence>, Arc<PlatformWallet>) {
    wallet_at(
        Arc::new(NoPersistence),
        ALICE_PHRASE,
        alice,
        &[alice, bob],
        vec![],
        PlatformVersion::latest(),
        None,
    )
    .await
}

/// The DashPay a protocol version 16 network holds keeps `contactRequest` open: a send between
/// identities that hold the secp256k1 DashPay keys is signed and handed to the network.
#[tokio::test]
async fn should_send_a_public_contact_request_on_the_latest_dashpay() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let (signer, signed) = counting_signer(ALICE_PHRASE, &alice);
    let (_manager, alice_wallet) = alice_on_the_latest_dashpay(&alice, &bob).await;
    expect_dashpay_nonce(&alice_wallet, &alice, 3).await;

    let sent = alice_wallet
        .test_dashpay()
        .send_public(&alice, &bob, &signer, &alice_crypto)
        .await;

    assert!(signed.load(Ordering::SeqCst) > 0, "{sent:?}");
    // The mock network answers no broadcast, so the request handed to it stays unconfirmed
    assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_some());
}

/// `privateContactRequest` is open there too: the request is sealed and reaches its payment.
#[tokio::test]
async fn should_pay_for_a_private_contact_request_on_the_latest_dashpay() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let (signer, _signed) = counting_signer(ALICE_PHRASE, &alice);
    let (_manager, alice_wallet) = alice_on_the_latest_dashpay(&alice, &bob).await;
    let paid = Arc::new(AtomicBool::new(false));
    let pay = {
        let paid = Arc::clone(&paid);
        move |_entry: BinaryData, _started: PaymentStarted| {
            paid.store(true, Ordering::SeqCst);
            std::future::ready(Ok(waited_at(ResponseMetadata::default())))
        }
    };

    let sent = alice_wallet
        .test_dashpay()
        .send_private(&alice, &bob, &signer, &alice_crypto, pay)
        .await;

    assert!(paid.load(Ordering::SeqCst), "{sent:?}");
}

/// Where the network's DashPay closes `contactRequest` to new documents, the network charges
/// for refusing a create of one. The wallet reads that from the contract and refuses before it
/// asks the signer for anything, holds no pair for the request and tracks none: the same send
/// is refused the same way again.
#[tokio::test]
async fn should_refuse_a_public_contact_request_before_signing_where_dashpay_closes_the_type() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let (signer, signed) = counting_signer(ALICE_PHRASE, &alice);
    let (_manager, alice_wallet) = alice_where_dashpay_closes_the_older_types(&alice, &bob).await;

    for _ in 0..2 {
        let sent = alice_wallet
            .test_dashpay()
            .send_public(&alice, &bob, &signer, &alice_crypto)
            .await;
        assert_closed_to_new_documents(&sent, "contactRequest");
    }

    assert_eq!(signed.load(Ordering::SeqCst), 0);
    assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());
    managed(&alice_wallet, ALICE, |managed| {
        assert!(managed.dashpay().sent_contact_requests().is_empty());
    })
    .await;
}

/// The same for `privateContactRequest`: refused before the signer is asked and before the
/// payment is built, with nothing left pending for the pair.
#[tokio::test]
async fn should_refuse_a_private_contact_request_before_signing_or_paying_where_dashpay_closes_the_type(
) {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let (signer, signed) = counting_signer(ALICE_PHRASE, &alice);
    let (_manager, alice_wallet) = alice_where_dashpay_closes_the_older_types(&alice, &bob).await;
    let paid = Arc::new(AtomicBool::new(false));

    for _ in 0..2 {
        let pay = {
            let paid = Arc::clone(&paid);
            move |_entry: BinaryData, _started: PaymentStarted| {
                paid.store(true, Ordering::SeqCst);
                std::future::ready(Ok(waited_at(ResponseMetadata::default())))
            }
        };
        let sent = alice_wallet
            .test_dashpay()
            .send_private(&alice, &bob, &signer, &alice_crypto, pay)
            .await;
        assert_closed_to_new_documents(&sent, PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME);
    }

    assert_eq!(signed.load(Ordering::SeqCst), 0);
    assert!(!paid.load(Ordering::SeqCst));
    assert!(!pending_to(&alice_wallet, ALICE, &bob).await);
    managed(&alice_wallet, ALICE, |managed| {
        assert!(managed.dashpay().sent_contact_requests().is_empty());
    })
    .await;
}

/// Accepting a request sends one back, so an accept is refused the same way where the reply's
/// type is closed: nothing is signed and the pair is not held.
#[tokio::test]
async fn should_refuse_to_accept_with_a_public_reply_where_dashpay_closes_the_type() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let (signer, signed) = counting_signer(ALICE_PHRASE, &alice);
    let request = public_request(&bob, &alice, 0);
    let (_manager, alice_wallet) = alice_where_dashpay_closes_the_older_types(&alice, &bob).await;
    track_incoming(&alice_wallet, &request).await;
    let view = alice_wallet.test_dashpay();

    let accepted = view
        .accept_contact_request_with_external_signer(
            &request,
            ShieldedAddressChoice::Give,
            &signer,
            &alice_crypto,
        )
        .await;

    assert_closed_to_new_documents(&accepted, "contactRequest");
    assert_eq!(signed.load(Ordering::SeqCst), 0);
    assert!(!view
        .public_contact_request_unconfirmed(&alice.id(), &bob.id())
        .await
        .unwrap());
}

/// A context provider that keeps the DashPay it was first given goes on serving the one from
/// before a protocol upgrade, which leaves both types open. The wallet asks the network, not
/// the provider: with the provider still on protocol version 15's DashPay and the network on
/// one that closes both types, both sends are refused before signing.
#[tokio::test]
async fn should_read_the_closed_type_from_the_network_and_not_from_a_provider_left_behind() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let (signer, signed) = counting_signer(ALICE_PHRASE, &alice);
    let (_manager, alice_wallet) = alice_where_dashpay_closes_the_older_types(&alice, &bob).await;
    let left_behind = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::Dashpay,
        classical(),
    )
    .unwrap();
    alice_wallet
        .identity()
        .core
        .sdk
        .set_context_provider(DashpayContractProvider(Arc::new(left_behind)))
        .unwrap();
    expect_sent_requests(&alice_wallet, &alice, vec![]).await;

    let public = alice_wallet
        .test_dashpay()
        .send_public(&alice, &bob, &signer, &alice_crypto)
        .await;
    assert_closed_to_new_documents(&public, "contactRequest");
    let private = alice_wallet
        .test_dashpay()
        .send_private(&alice, &bob, &signer, &alice_crypto, |_entry, _started| {
            std::future::ready(Ok(waited_at(ResponseMetadata::default())))
        })
        .await;
    assert_closed_to_new_documents(&private, PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME);
    assert_eq!(signed.load(Ordering::SeqCst), 0);
}

/// `identity` as protocol version 16 registers one: without the classical encryption and
/// decryption keys a contact request needs.
fn without_classical_dashpay_keys(mut identity: Identity) -> Identity {
    identity
        .public_keys_mut()
        .retain(|_, key| key.purpose() == Purpose::AUTHENTICATION);
    identity
}

/// Where DashPay closes `contactRequest`, that is the reason a request is refused for, also
/// when the sender or the recipient holds only the keys protocol version 16 gives an identity:
/// adding a classical key would not let the request through there.
#[tokio::test]
async fn should_name_the_closed_type_when_a_side_has_no_classical_encryption_key() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let (new_alice, new_bob) = (
        without_classical_dashpay_keys(alice.clone()),
        without_classical_dashpay_keys(bob.clone()),
    );
    for (from, to) in [
        (&new_alice, &bob),
        (&alice, &new_bob),
        (&new_alice, &new_bob),
    ] {
        let (signer, signed) = counting_signer(ALICE_PHRASE, from);
        let (_manager, alice_wallet) = alice_where_dashpay_closes_the_older_types(from, to).await;

        for _ in 0..2 {
            let sent = alice_wallet
                .test_dashpay()
                .send_public(from, to, &signer, &alice_crypto)
                .await;
            assert_closed_to_new_documents(&sent, "contactRequest");
        }

        assert_eq!(signed.load(Ordering::SeqCst), 0);
        assert!(unconfirmed_to(&alice_wallet, ALICE, to).await.is_none());
    }
}

/// Where the type is open, the missing key is the reason, and nothing was sent.
#[tokio::test]
async fn should_name_the_missing_key_as_not_sent_where_dashpay_takes_the_request() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let new_alice = without_classical_dashpay_keys(alice.clone());
    let new_bob = without_classical_dashpay_keys(bob.clone());
    for (from, to, missing) in [
        (&new_alice, &bob, "Identity has no enabled"),
        (&alice, &new_bob, "Recipient identity has no enabled"),
    ] {
        let (signer, signed) = counting_signer(ALICE_PHRASE, from);
        let (_manager, alice_wallet) = alice_with(from, to).await;

        let error = alice_wallet
            .test_dashpay()
            .send_public(from, to, &signer, &alice_crypto)
            .await
            .unwrap_err();

        assert_matches!(error.dispatched_source(), PlatformWalletError::InvalidIdentityData(message)
            if message.starts_with(missing));
        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
        assert_eq!(signed.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn should_adopt_a_request_already_on_platform_where_dashpay_closes_the_type() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let (signer, signed) = counting_signer(ALICE_PHRASE, &alice);
    let reference = {
        let (_manager, earlier) = alice_with(&alice, &bob).await;
        expect_dashpay_nonce(&earlier, &alice, 3).await;
        let _ = earlier
            .test_dashpay()
            .send_public(&alice, &bob, &signer, &alice_crypto)
            .await;
        unconfirmed_to(&earlier, ALICE, &bob).await.unwrap().1
    };
    let signatures = signed.load(Ordering::SeqCst);

    let (_manager, upgraded) = alice_where_dashpay_closes_the_older_types(&alice, &bob).await;
    expect_sent_request(
        &upgraded,
        &alice,
        &bob,
        reference,
        Some(sent_request_document(&alice, &bob, reference)),
    )
    .await;
    let adopted = upgraded
        .test_dashpay()
        .send_public(&alice, &bob, &signer, &alice_crypto)
        .await
        .unwrap();

    assert_eq!(adopted.account_reference, reference);
    assert_eq!(signed.load(Ordering::SeqCst), signatures);
}

#[tokio::test]
async fn should_report_a_contact_request_whose_signature_was_cancelled_as_not_sent() {
    let (alice, bob) = participants();
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
    let signer = crate::test_support::signing::CancelledPrompt::default();

    let error = alice_wallet
        .test_dashpay()
        .send_public(&alice, &bob, &signer, &crypto_for(ALICE_PHRASE))
        .await
        .unwrap_err();

    assert_eq!(signer.times_asked(), 1, "{error:?}");
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_none());
}

#[tokio::test]
async fn should_report_a_private_request_that_failed_before_its_payment_as_not_sent() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let new_bob = without_classical_dashpay_keys(bob.clone());

    let (_manager, alice_wallet) = alice_with(&alice, &new_bob).await;
    let missing_key = alice_wallet
        .test_dashpay()
        .send_private(
            &alice,
            &new_bob,
            &signer(ALICE_PHRASE, &alice),
            &alice_crypto,
            no_payment,
        )
        .await
        .unwrap_err();
    assert_matches!(missing_key.dispatched_source(), PlatformWalletError::InvalidIdentityData(message)
        if message.starts_with("Recipient identity has no enabled"));
    assert_eq!(
        missing_key.payment_delivery(),
        crate::PaymentDelivery::NotSent
    );
    assert!(!pending_to(&alice_wallet, ALICE, &new_bob).await);

    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let cancelled = crate::test_support::signing::CancelledPrompt::default();
    let error = alice_wallet
        .test_dashpay()
        .send_private(&alice, &bob, &cancelled, &alice_crypto, no_payment)
        .await
        .unwrap_err();
    assert_eq!(cancelled.times_asked(), 1, "{error:?}");
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert!(!pending_to(&alice_wallet, ALICE, &bob).await);
}

#[tokio::test]
async fn should_keep_a_private_request_whose_payment_failed_as_possibly_sent() {
    let (alice, bob) = participants();
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;

    let error = alice_wallet
        .test_dashpay()
        .send_private(
            &alice,
            &bob,
            &signer(ALICE_PHRASE, &alice),
            &crypto_for(ALICE_PHRASE),
            |_: BinaryData, _: PaymentStarted| {
                std::future::ready(Err(PlatformWalletError::InvalidIdentityData(
                    "the payment failed".to_string(),
                )))
            },
        )
        .await
        .unwrap_err();

    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
}

/// Every read of the private store fails from here on.
async fn fail_store_reads(wallet: &PlatformWallet) {
    let mut sdk = (*wallet.identity().core.sdk).clone();
    sdk.mock()
        .remove_fetch_expectation::<PrivateDocumentEntries, _>(PrivateDocumentEntriesQuery::new(
            dashpay_contract().unwrap().id(),
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            0,
        ))
        .await;
}

/// The store read every contact request starts with runs before the pair is claimed, so its
/// failure sent nothing; while an earlier request of the pair is unconfirmed, that one may
/// still execute and the failure stays possibly sent.
#[tokio::test]
async fn should_report_a_failed_store_read_as_not_sent_unless_an_earlier_request_is_open() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let alice_signer = signer(ALICE_PHRASE, &alice);

    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    fail_store_reads(&alice_wallet).await;
    let view = alice_wallet.test_dashpay();
    let public = view
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await
        .unwrap_err();
    let private = view
        .send_private(&alice, &bob, &alice_signer, &alice_crypto, no_payment)
        .await
        .unwrap_err();
    let request = public_request(&bob, &alice, 0);
    let accepted = view
        .accept_contact_request_with_external_signer(
            &request,
            ShieldedAddressChoice::Give,
            &alice_signer,
            &alice_crypto,
        )
        .await
        .unwrap_err();
    let accepted_privately = view
        .accept_private_contact_request(
            &request,
            ShieldedAddressChoice::Give,
            &alice_signer,
            &alice_crypto,
            no_payment,
        )
        .await
        .unwrap_err();
    let accepted_in_kind = view
        .accept_contact_request_replying_in_kind(
            &request,
            ShieldedAddressChoice::Give,
            &alice_signer,
            &alice_crypto,
            no_payment,
        )
        .await
        .unwrap_err();
    // An accept asked about the pair the wrong way round, for a sender the wallet does not
    // hold, could not say nothing was sent.
    for error in [
        public,
        private,
        accepted,
        accepted_privately,
        accepted_in_kind,
    ] {
        assert_matches!(error.dispatched_source(), PlatformWalletError::Sdk(_));
        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
    }

    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    expect_dashpay_nonce(&alice_wallet, &alice, 3).await;
    let view = alice_wallet.test_dashpay();
    view.send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await
        .unwrap_err();
    assert!(unconfirmed_to(&alice_wallet, ALICE, &bob).await.is_some());
    fail_store_reads(&alice_wallet).await;
    let again = view
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await
        .unwrap_err();
    assert_matches!(&again, PlatformWalletError::Sdk(_));
    assert_eq!(again.payment_delivery(), crate::PaymentDelivery::MaybeSent);
}

/// The same while an earlier private request of the pair may have been paid: it may still
/// execute, so no send and no accept that fails its store read says nothing was sent.
#[tokio::test]
async fn should_keep_a_failed_store_read_possibly_sent_while_a_private_request_is_pending() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let alice_signer = signer(ALICE_PHRASE, &alice);
    let request = public_request(&bob, &alice, 0);
    let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
    let view = alice_wallet.test_dashpay();

    view.send_private(
        &alice,
        &bob,
        &alice_signer,
        &alice_crypto,
        |_: BinaryData, started: PaymentStarted| {
            started.mark();
            std::future::ready(Err(PlatformWalletError::InvalidIdentityData(
                "the payment's outcome is unknown".to_string(),
            )))
        },
    )
    .await
    .unwrap_err();
    assert!(pending_to(&alice_wallet, ALICE, &bob).await);
    fail_store_reads(&alice_wallet).await;

    let private = view
        .send_private(&alice, &bob, &alice_signer, &alice_crypto, no_payment)
        .await
        .unwrap_err();
    let public = view
        .send_public(&alice, &bob, &alice_signer, &alice_crypto)
        .await
        .unwrap_err();
    let accepted_privately = view
        .accept_private_contact_request(
            &request,
            ShieldedAddressChoice::Give,
            &alice_signer,
            &alice_crypto,
            no_payment,
        )
        .await
        .unwrap_err();
    let accepted_in_kind = view
        .accept_contact_request_replying_in_kind(
            &request,
            ShieldedAddressChoice::Give,
            &alice_signer,
            &alice_crypto,
            no_payment,
        )
        .await
        .unwrap_err();
    let accepted_publicly = view
        .accept_contact_request_with_external_signer(
            &request,
            ShieldedAddressChoice::Give,
            &alice_signer,
            &alice_crypto,
        )
        .await
        .unwrap_err();
    for error in [
        private,
        public,
        accepted_privately,
        accepted_in_kind,
        accepted_publicly,
    ] {
        assert_matches!(&error, PlatformWalletError::Sdk(_));
        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
    }
}

/// A payment only the shielded store's journal still holds the pair for keeps it possibly
/// sent too, in the direction it was paid.
#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_keep_a_failed_store_read_possibly_sent_while_only_the_journal_holds_the_pair() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let alice_signer = signer(ALICE_PHRASE, &alice);
    for (pair, delivery) in [
        ((alice.id(), bob.id()), crate::PaymentDelivery::MaybeSent),
        ((bob.id(), alice.id()), crate::PaymentDelivery::NotSent),
    ] {
        let (_manager, alice_wallet) = alice_with(&alice, &bob).await;
        alice_wallet
            .persister()
            .note_journaled_private_payments([([0x4A; 32], pair.0, pair.1)]);
        assert!(!pending_to(&alice_wallet, ALICE, &bob).await);
        fail_store_reads(&alice_wallet).await;

        let error = alice_wallet
            .test_dashpay()
            .send_private(&alice, &bob, &alice_signer, &alice_crypto, no_payment)
            .await
            .unwrap_err();

        assert_matches!(error.dispatched_source(), PlatformWalletError::Sdk(_));
        assert_eq!(error.payment_delivery(), delivery, "{pair:?}");
    }
}

/// `phrase`'s identity as protocol version 16 registers one: the keys for key exchanges, and no
/// classical DashPay pair.
fn without_classical_pair(phrase: &str, id: [u8; 32]) -> Identity {
    let identity = identity_with_key_exchange_keys(phrase, id);
    without_key(
        &without_key(&identity, ENCRYPTION_KEY_ID),
        DECRYPTION_KEY_ID,
    )
}

/// Tracks a request through a key exchange from `sender` to `recipient` in the wallet of `owner`,
/// one of the two.
async fn track_through_key_exchange(
    wallet: &PlatformWallet,
    owner: &Identity,
    sender: &Identity,
    recipient: &Identity,
) {
    let request = ContactRequest::new(
        sender.id(),
        recipient.id(),
        0,
        0,
        0,
        Vec::new(),
        0,
        BLOCK_TIME_MS,
    );
    assert!(request.came_through_key_exchange());
    let iw = wallet.identity();
    let mut wm = iw.core.wallet_manager.write().await;
    let managed = wm
        .info_mut(&wallet.wallet_id())
        .identity_manager
        .managed_identity_mut(&owner.id())
        .unwrap();
    if owner.id() == sender.id() {
        managed.add_sent_contact_request(request, &iw.persister)
    } else {
        managed.add_incoming_contact_request(request, &iw.persister)
    }
    .unwrap();
}

/// Notes that the wallet has read `owner`'s requests through key exchanges, as its sync does.
async fn note_key_exchange_requests_read(wallet: &PlatformWallet, owner: &Identity) {
    let iw = wallet.identity();
    let mut wm = iw.core.wallet_manager.write().await;
    wm.info_mut(&wallet.wallet_id())
        .identity_manager
        .managed_identity_mut(&owner.id())
        .unwrap()
        .key_exchange_requests_read_mut()
        .cover(ReadOf::Exchanges, 1);
}

/// At protocol version 16 every type of contact request is open, so the route follows the two
/// identities' keys: an older type, which gives a key Core can pay, where both hold the
/// classical pair, and a key exchange where one of them does not. A contact that takes only the
/// older types is out of reach until the sender adds the pair.
#[tokio::test]
async fn should_route_a_request_by_the_keys_both_identities_hold() {
    let latest = PlatformVersion::latest();
    let (classical_alice, classical_bob) = participants();
    let alice = identity_with_key_exchange_keys(ALICE_PHRASE, ALICE);
    let new_alice = without_classical_pair(ALICE_PHRASE, ALICE);
    let new_bob = without_classical_pair(BOB_PHRASE, BOB);

    use ContactRequestRoute::{
        Classical, ClassicalKeysMissing, KeyExchange, KeyExchangeKeysMissing,
    };
    let bob = identity_with_key_exchange_keys(BOB_PHRASE, BOB);
    for (case, from, to, unknown_contact, known_contact) in [
        (
            "both hold the pair",
            &alice,
            &classical_bob,
            Classical,
            Classical,
        ),
        (
            "the contact lacks it",
            &alice,
            &new_bob,
            Classical,
            KeyExchange,
        ),
        (
            "the contact lacks it, the sender lacks the other keys",
            &classical_alice,
            &new_bob,
            Classical,
            KeyExchangeKeysMissing,
        ),
        (
            "the sender lacks it",
            &new_alice,
            &bob,
            KeyExchange,
            KeyExchange,
        ),
        (
            "the sender lacks it, the contact holds nothing else",
            &new_alice,
            &classical_bob,
            KeyExchange,
            ClassicalKeysMissing,
        ),
        (
            "neither holds it",
            &new_alice,
            &new_bob,
            KeyExchange,
            KeyExchange,
        ),
    ] {
        let (_manager, wallet) = wallet_proved_at(
            ALICE_PHRASE,
            from,
            &[from, to],
            latest,
            latest.protocol_version,
        )
        .await;
        let iw = wallet.identity();
        assert_eq!(
            iw.contact_request_route(&from.id(), None).await.unwrap(),
            unknown_contact,
            "{case}, contact not known"
        );
        assert_eq!(
            iw.contact_request_route(&from.id(), Some(&to.id()))
                .await
                .unwrap(),
            known_contact,
            "{case}"
        );
    }
}

/// Which of a sender and a contact hold the keys for one kind of request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Both,
    Sender,
    Contact,
    Neither,
}

impl Held {
    const ALL: [Self; 4] = [Self::Both, Self::Sender, Self::Contact, Self::Neither];

    fn by_sender(self) -> bool {
        matches!(self, Self::Both | Self::Sender)
    }

    fn by_contact(self) -> bool {
        matches!(self, Self::Both | Self::Contact)
    }
}

/// `identity`, which has the classical DashPay pair and the two keys for key exchanges, with only
/// those it is to hold.
fn holding_keys(identity: &Identity, classical: bool, exchange: bool) -> Identity {
    let mut identity = identity.clone();
    for (held, key_ids) in [
        (classical, [ENCRYPTION_KEY_ID, DECRYPTION_KEY_ID]),
        (exchange, [KEY_EXCHANGE_KEY_ID, KEY_EXCHANGE_SIGNING_KEY_ID]),
    ] {
        if !held {
            for key_id in key_ids {
                identity = without_key(&identity, key_id);
            }
        }
    }
    identity
}

/// The route from `from` to `to` with the switch for paying address roots at
/// `root_outputs_are_active`. `None` while the wallet has yet to read what `from` sent through key
/// exchanges.
async fn route_with_switch(
    wallet: &PlatformWallet,
    from: &Identity,
    to: Option<&Identity>,
    root_outputs_are_active: bool,
) -> Option<ContactRequestRoute> {
    let to = to.map(|to| to.id());
    match wallet
        .identity()
        .route_to(&from.id(), to.as_ref(), root_outputs_are_active)
        .await
    {
        Ok(route) => Some(route),
        Err(PlatformWalletError::PrivateContactStoreNotRead(id)) if id == from.id() => None,
        Err(error) => panic!("{error:?}"),
    }
}

/// The route for every pair, in both positions of the switch (`ROOT_OUTPUTS_ARE_ACTIVE`): by who
/// holds the classical pair, who holds the keys for key exchanges, whether a request through one
/// went between the two, whether the network's DashPay takes the older types, and whether the wallet
/// has read its requests through key exchanges.
///
/// The answers with the switch off are those the wallet gave before it had one. Where it is on, a
/// pair that holds the keys for both kinds goes through a key exchange, and so does a sender that
/// holds both while the contact is not known. Nothing else changes. The call hosts use follows
/// `ROOT_OUTPUTS_ARE_ACTIVE`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_route_every_pair_by_its_keys_in_both_positions_of_the_switch() {
    use ContactRequestRoute::{
        Classical, ClassicalKeysMissing, KeyExchange, KeyExchangeKeysMissing,
    };
    // By who holds the classical pair, then by who holds the keys for key exchanges, both in the
    // order of `Held::ALL`
    const OFF: [[ContactRequestRoute; 4]; 4] = [
        [Classical, Classical, Classical, Classical],
        [
            KeyExchange,
            KeyExchange,
            KeyExchangeKeysMissing,
            KeyExchangeKeysMissing,
        ],
        [
            KeyExchange,
            ClassicalKeysMissing,
            KeyExchangeKeysMissing,
            ClassicalKeysMissing,
        ],
        [
            KeyExchange,
            KeyExchange,
            KeyExchangeKeysMissing,
            KeyExchangeKeysMissing,
        ],
    ];
    let rows: Vec<_> = Held::ALL
        .into_iter()
        .zip(OFF)
        .map(|(classical, answers)| tokio::spawn(check_routes(classical, answers)))
        .collect();
    for row in rows {
        row.await.expect("every route of the row is as expected");
    }
}

/// One row of the table: the pairs in which `classical` hold the classical pair, with the answers
/// while the switch is off, by who holds the keys for key exchanges.
async fn check_routes(classical: Held, off: [ContactRequestRoute; 4]) {
    use ContactRequestRoute::{Classical, KeyExchange, KeyExchangeKeysMissing};
    let latest = PlatformVersion::latest();
    let dashpay = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::Dashpay,
        latest,
    )
    .unwrap();
    let closed = dashpay_closing_the_older_request_types();
    let full_alice = identity_with_key_exchange_keys(ALICE_PHRASE, ALICE);
    let full_bob = identity_with_key_exchange_keys(BOB_PHRASE, BOB);

    for (exchange, answer) in Held::ALL.into_iter().zip(off) {
        let alice = holding_keys(&full_alice, classical.by_sender(), exchange.by_sender());
        let bob = holding_keys(&full_bob, classical.by_contact(), exchange.by_contact());
        let hold_both_kinds = classical == Held::Both && exchange == Held::Both;
        let through_exchange = if exchange.by_sender() {
            KeyExchange
        } else {
            KeyExchangeKeysMissing
        };
        for older_open in [true, false] {
            for used in [None, Some((&alice, &bob)), Some((&bob, &alice))] {
                let sdk = dashpay_sdk_serving(
                    if older_open { &dashpay } else { &closed }.clone(),
                    &[&alice, &bob],
                    vec![],
                    latest,
                    Some(latest.protocol_version),
                )
                .await;
                let (_manager, wallet) =
                    wallet_with_sdk(sdk, Arc::new(NoPersistence), ALICE_PHRASE, &alice).await;
                if let Some((sender, recipient)) = used {
                    track_through_key_exchange(&wallet, &alice, sender, recipient).await;
                }
                for read in [false, true] {
                    if read {
                        note_key_exchange_requests_read(&wallet, &alice).await;
                    }
                    let case = format!(
                        "classical pair: {classical:?}, exchange keys: {exchange:?}, older \
                         types open: {older_open}, used: {}, read: {read}",
                        used.is_some()
                    );
                    let (off, on) = if used.is_some() || !older_open {
                        (Some(through_exchange), Some(through_exchange))
                    } else if hold_both_kinds {
                        (read.then_some(Classical), Some(KeyExchange))
                    } else {
                        (Some(answer), Some(answer))
                    };
                    assert_eq!(
                        route_with_switch(&wallet, &alice, Some(&bob), false).await,
                        off,
                        "off, {case}"
                    );
                    assert_eq!(
                        route_with_switch(&wallet, &alice, Some(&bob), true).await,
                        on,
                        "on, {case}"
                    );
                    let as_released = wallet
                        .identity()
                        .contact_request_route(&alice.id(), Some(&bob.id()))
                        .await
                        .ok();
                    let switched = if ROOT_OUTPUTS_ARE_ACTIVE { on } else { off };
                    assert_eq!(as_released, switched, "as released, {case}");

                    let goes_older = older_open && classical.by_sender();
                    let unknown_contact = if goes_older {
                        Classical
                    } else {
                        through_exchange
                    };
                    assert_eq!(
                        route_with_switch(&wallet, &alice, None, false).await,
                        Some(unknown_contact),
                        "off, contact not known, {case}"
                    );
                    let unknown_contact = if exchange.by_sender() {
                        KeyExchange
                    } else {
                        unknown_contact
                    };
                    assert_eq!(
                        route_with_switch(&wallet, &alice, None, true).await,
                        Some(unknown_contact),
                        "on, contact not known, {case}"
                    );
                }
            }
        }
    }
}

/// An identity that can use key exchanges, by the route's own test, shows a code that holds a key
/// for a request through one, and no private key. Any other shows the code every release so far
/// does: one that lacks a key for exchanges, and any on a network without them. Where the network
/// does not say, the wallet's copy of the identity does.
#[tokio::test]
async fn should_show_a_private_key_only_in_the_code_of_an_identity_without_key_exchanges() {
    let latest = PlatformVersion::latest().protocol_version;
    let (classical, _) = participants();
    let both = identity_with_key_exchange_keys(ALICE_PHRASE, ALICE);
    let new = without_classical_pair(ALICE_PHRASE, ALICE);
    use ContactCodeKind::{KeyExchangeRequest, OlderRequest};
    for (case, identity, network, kind) in [
        ("both kinds of keys", &both, latest, KeyExchangeRequest),
        ("only those for exchanges", &new, latest, KeyExchangeRequest),
        ("none for exchanges", &classical, latest, OlderRequest),
        ("a network without exchanges", &both, 15, OlderRequest),
    ] {
        let version = PlatformVersion::get(network).unwrap();
        let (_manager, wallet) =
            wallet_proved_at(ALICE_PHRASE, identity, &[identity], version, network).await;
        let crypto = crypto_for(ALICE_PHRASE);
        let shown = wallet
            .test_dashpay()
            .show_contact_code(&identity.id(), "alice", &crypto)
            .await
            .expect("a code");
        // This wallet has no shielded store to record a code in
        assert_eq!((shown.kind, shown.recorded), (kind, false), "{case}");
        let code = shown.code;
        assert_eq!(contact_code_kind(&code).unwrap(), kind, "{case}");
        assert_eq!(contact_code_username(&code).unwrap(), "alice");

        let (_, blob) = parse_dashpay_contact_uri(&code).unwrap();
        let expiry = u32::from_be_bytes(blob[1..5].try_into().unwrap());
        assert_eq!(expiry, shown.valid_until, "{case}");
        assert!(u64::from(expiry) > now_secs() + 3_000, "{case}");
        let older = auto_accept_derivation_path(wallet.network(), expiry).unwrap();
        let private_key = crypto.export_auto_accept_private_key(&older).await.unwrap();
        let shows_it = blob[6..] == private_key.to_bytes()[..];
        assert_eq!(shows_it, kind == OlderRequest, "{case}");
        if !shows_it {
            let id = identity.id();
            let path = contact_code_key_derivation_path(wallet.network(), expiry).unwrap();
            let key = crypto.auto_accept_key(&path, &id).await.unwrap();
            assert_eq!(blob, key.to_code(expiry).to_vec(), "{case}");
            // As the signer does, the provider gives neither at the other's path
            assert!(crypto.auto_accept_key(&older, &id).await.is_err());
            assert!(crypto.export_auto_accept_private_key(&path).await.is_err());
            // The older code of this second holds that private key
            let led_to = AutoAcceptKey::derive(&private_key.to_bytes(), id.as_bytes());
            assert_ne!(blob, led_to.to_code(expiry).to_vec(), "{case}");
        }
    }

    // A network whose version is not proved
    for (identity, kind) in [(&both, KeyExchangeRequest), (&classical, OlderRequest)] {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .unwrap();
        let (_manager, wallet) =
            wallet_with_sdk(sdk, Arc::new(NoPersistence), ALICE_PHRASE, identity).await;
        let shown = wallet
            .test_dashpay()
            .show_contact_code(&identity.id(), "alice", &crypto_for(ALICE_PHRASE))
            .await
            .expect("a code without a connection");
        assert_eq!(contact_code_kind(&shown.code).unwrap(), kind);
    }
}

/// A provider that does not say how it derives the key of a code for key exchanges is refused, with
/// its private key not asked for. The code of the older types needs nothing new of it.
#[tokio::test]
async fn should_not_ask_a_provider_for_a_private_key_in_place_of_the_code_key() {
    let latest = PlatformVersion::latest();
    let (classical, _) = participants();
    let both = identity_with_key_exchange_keys(ALICE_PHRASE, ALICE);
    for (identity, exported) in [(&both, false), (&classical, true)] {
        let version = latest.protocol_version;
        let (_manager, wallet) =
            wallet_proved_at(ALICE_PHRASE, identity, &[identity], latest, version).await;
        let crypto = HookedCrypto::new(ALICE_PHRASE);
        let shown = wallet
            .test_dashpay()
            .show_contact_code(&identity.id(), "alice", &crypto)
            .await;
        assert_eq!(shown.is_ok(), exported, "{shown:?}");
        assert_eq!(crypto.exported.load(Ordering::SeqCst), exported);
        if let Err(error) = shown {
            assert!(error.to_string().contains("not supported"), "{error}");
        }
    }
}

/// Below protocol version 16 there is no key exchange to go through: the older send names the
/// key that is missing.
#[tokio::test]
async fn should_route_every_request_the_older_way_where_there_are_no_key_exchanges() {
    let (alice, _) = participants();
    let new_bob = without_classical_pair(BOB_PHRASE, BOB);
    let (_manager, wallet) = wallet_proved_at(
        ALICE_PHRASE,
        &alice,
        &[&alice, &new_bob],
        PlatformVersion::get(15).unwrap(),
        15,
    )
    .await;

    let route = wallet
        .identity()
        .contact_request_route(&alice.id(), Some(&new_bob.id()))
        .await;

    assert_matches!(route, Ok(ContactRequestRoute::Classical));
}

/// Where DashPay closes the older types, the classical pair of both identities is of no use.
#[tokio::test]
async fn should_route_through_a_key_exchange_where_dashpay_closes_the_older_types() {
    let latest = PlatformVersion::latest();
    let alice = identity_with_key_exchange_keys(ALICE_PHRASE, ALICE);
    let (_, bob) = participants();
    let sdk = dashpay_sdk_serving(
        dashpay_closing_the_older_request_types(),
        &[&alice, &bob],
        vec![],
        latest,
        Some(latest.protocol_version),
    )
    .await;
    let (_manager, wallet) =
        wallet_with_sdk(sdk, Arc::new(NoPersistence), ALICE_PHRASE, &alice).await;

    let route = wallet
        .identity()
        .contact_request_route(&alice.id(), Some(&bob.id()))
        .await;

    assert_matches!(route, Ok(ContactRequestRoute::KeyExchange));
}

/// Two identities with a request through a key exchange between them, in either direction, stay
/// with key exchanges though both hold the classical pair: an older request after one sent would be
/// passed over, and one received is answered the way it came.
#[tokio::test]
async fn should_stay_with_key_exchanges_once_a_request_went_through_one() {
    let latest = PlatformVersion::latest();
    let alice = identity_with_key_exchange_keys(ALICE_PHRASE, ALICE);
    let (_, bob) = participants();
    for (sender, recipient) in [(&alice, &bob), (&bob, &alice)] {
        let (_manager, wallet) = wallet_proved_at(
            ALICE_PHRASE,
            &alice,
            &[&alice, &bob],
            latest,
            latest.protocol_version,
        )
        .await;
        track_through_key_exchange(&wallet, &alice, sender, recipient).await;

        let route = wallet
            .identity()
            .contact_request_route(&alice.id(), Some(&bob.id()))
            .await;

        assert_matches!(route, Ok(ContactRequestRoute::KeyExchange));
    }
}

/// A wallet restored from its seed, or on another device, may have sent the contact a request
/// through a key exchange it has not read yet. Where the two hold keys for one, the route names no
/// older type and the older sends sign nothing, until those requests are read.
#[tokio::test]
async fn should_wait_for_the_requests_through_key_exchanges_before_an_older_one() {
    let latest = PlatformVersion::latest();
    let alice = identity_with_key_exchange_keys(ALICE_PHRASE, ALICE);
    let bob = identity_with_key_exchange_keys(BOB_PHRASE, BOB);
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let (signer, signed) = counting_signer(ALICE_PHRASE, &alice);
    let (_manager, wallet) = wallet_proved_at(
        ALICE_PHRASE,
        &alice,
        &[&alice, &bob],
        latest,
        latest.protocol_version,
    )
    .await;
    let iw = wallet.identity();
    let (alice_id, bob_id) = (alice.id(), bob.id());
    let route = || iw.contact_request_route(&alice_id, Some(&bob_id));

    let unread = route().await.expect_err("not read");
    assert_matches!(unread, PlatformWalletError::PrivateContactStoreNotRead(id) if id == alice.id());
    assert!(unread.is_retryable());
    let view = wallet.test_dashpay();
    let private = view
        .send_private(
            &alice,
            &bob,
            &signer,
            &alice_crypto,
            |_entry: BinaryData, _started: PaymentStarted| async { panic!("nothing is paid for") },
        )
        .await
        .expect_err("not read");
    let public = view
        .send_public(&alice, &bob, &signer, &alice_crypto)
        .await
        .expect_err("not read");
    for refused in [private, public] {
        assert_matches!(
            refused.dispatched_source(),
            PlatformWalletError::PrivateContactStoreNotRead(id) if *id == alice.id()
        );
        assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);
    }
    assert_eq!(signed.load(Ordering::SeqCst), 0);

    note_key_exchange_requests_read(&wallet, &alice).await;
    assert_matches!(route().await, Ok(ContactRequestRoute::Classical));
}

/// While a request through a key exchange to the contact is paid for and not read back, an older one
/// is neither signed nor paid for: once the other lands, the contact passes over it.
#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_refuse_an_older_request_while_one_through_a_key_exchange_is_pending() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let (signer, signed) = counting_signer(ALICE_PHRASE, &alice);
    let (_manager, wallet) = alice_on_the_latest_dashpay(&alice, &bob).await;
    {
        let iw = wallet.identity();
        let mut wm = iw.core.wallet_manager.write().await;
        wm.info_mut(&wallet.wallet_id())
            .identity_manager
            .managed_identity_mut(&alice.id())
            .unwrap()
            .claim_key_exchange_request(bob.id(), [7; 32])
            .expect("free");
    }
    let view = wallet.test_dashpay();
    assert!(view
        .private_pair_held(&alice.id(), &bob.id())
        .await
        .unwrap());

    let private = view
        .send_private(
            &alice,
            &bob,
            &signer,
            &alice_crypto,
            |_entry: BinaryData, _started: PaymentStarted| async { panic!("nothing is paid for") },
        )
        .await
        .expect_err("held");
    let public = view
        .send_public(&alice, &bob, &signer, &alice_crypto)
        .await
        .expect_err("held");
    for refused in [private, public] {
        assert_matches!(
            refused.dispatched_source(),
            PlatformWalletError::PrivateContactRequestPending(id) if *id == bob.id()
        );
        assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);
    }
    assert_eq!(signed.load(Ordering::SeqCst), 0);
}

/// The contact would pass over an older request sent after one through a key exchange
/// (`freshness`), so neither older type is signed, and nothing is paid for.
#[tokio::test]
async fn should_refuse_an_older_request_after_one_through_a_key_exchange() {
    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let (signer, signed) = counting_signer(ALICE_PHRASE, &alice);
    let (_manager, wallet) = alice_on_the_latest_dashpay(&alice, &bob).await;
    track_through_key_exchange(&wallet, &alice, &alice, &bob).await;
    let view = wallet.test_dashpay();

    let private = view
        .send_private(
            &alice,
            &bob,
            &signer,
            &alice_crypto,
            |_entry: BinaryData, _started: PaymentStarted| async { panic!("nothing is paid for") },
        )
        .await;
    assert_matches!(
        source_of(&private),
        Err(PlatformWalletError::InvalidParameter(message))
            if message.contains("through a key exchange")
    );
    let public = view.send_public(&alice, &bob, &signer, &alice_crypto).await;
    assert_matches!(
        source_of(&public),
        Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(
            _
        ))
    );
    assert_eq!(signed.load(Ordering::SeqCst), 0);
    managed(&wallet, ALICE, |managed| {
        let sent = managed.dashpay().outgoing_request(&bob.id()).unwrap();
        assert!(sent.came_through_key_exchange());
        assert!(!managed.dashpay().private_reply_pending(&bob.id()));
    })
    .await;
}

#[tokio::test]
async fn should_store_an_unignore_retried_after_a_refused_store() {
    let (alice, bob) = participants();
    for kind in [PersistenceErrorKind::Transient, PersistenceErrorKind::Fatal] {
        let persistence = RecordingPersistence::for_scan();
        let (_manager, bob_wallet) = wallet_on(
            Arc::clone(&persistence),
            BOB_PHRASE,
            &bob,
            &[&alice, &bob],
            vec![],
        )
        .await;
        let view = bob_wallet.test_dashpay();
        view.ignore_contact_sender(&bob.id(), &alice.id())
            .await
            .unwrap();
        persistence.refuse_stores(Some(kind));
        view.unignore_contact_sender(&bob.id(), &alice.id())
            .await
            .unwrap_err();
        persistence.refuse_stores(None);

        view.unignore_contact_sender(&bob.id(), &alice.id())
            .await
            .unwrap();

        assert!(persistence
            .contacts()
            .iter()
            .any(|changeset| changeset.unignored.contains(&(bob.id(), alice.id()))));
    }
}

#[tokio::test]
async fn should_never_store_a_refresh_it_reported_as_failed() {
    let (alice, bob) = participants();
    let stale = without_key(&bob, DECRYPTION_KEY_ID);
    let persistence = RecordingPersistence::for_scan();
    let (_manager, bob_wallet) = wallet_on(
        Arc::clone(&persistence),
        BOB_PHRASE,
        &stale,
        &[&alice, &bob],
        vec![],
    )
    .await;
    let stored = || persistence.stored.lock().unwrap().len();
    let before = stored();

    persistence.refuse_stores(Some(PersistenceErrorKind::Transient));
    let refused = bob_wallet
        .identity()
        .refresh_identity(&bob.id(), None)
        .await;
    persistence.refuse_stores(None);

    assert_matches!(
        refused,
        Err(PlatformWalletError::PersisterStore(error)) if error.is_transient());
    bob_wallet.flush_persist().unwrap();
    assert_eq!(stored(), before);
    managed(&bob_wallet, BOB, |managed| {
        assert!(!managed
            .identity
            .public_keys()
            .contains_key(&DECRYPTION_KEY_ID));
    })
    .await;
}

/// The evidence of a public request this call did not send but found on Platform with a proved
/// read: the step is named, with the reason it holds no wait of this call.
fn adopted_request_evidence() -> WriteEvidence {
    WriteEvidence::absent(
        WriteStep::DashPayContactRequest,
        AbsentWait::EarlierResultAdopted,
    )
}

/// A send that finds its request on Platform, where an earlier send left it, sends nothing and
/// waits for nothing: it names the step and says that an earlier result was adopted. So it is for
/// the request a restarted wallet finds before it signs, and for the held request of an earlier
/// send of this wallet that the retry's read settles.
#[tokio::test]
async fn should_say_a_public_request_found_on_platform_was_adopted_from_an_earlier_send() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let again = ContactRequestIntent::Again;

    let reference = {
        let (_manager, earlier) = alice_with(&alice, &bob).await;
        expect_dashpay_nonce(&earlier, &alice, 3).await;
        let _ = earlier
            .test_dashpay()
            .send_public(&alice, &bob, &alice_signer, &alice_crypto)
            .await;
        unconfirmed_to(&earlier, ALICE, &bob).await.unwrap().1
    };
    let (_manager, restarted) = alice_with(&alice, &bob).await;
    expect_dashpay_nonce(&restarted, &alice, 4).await;
    expect_sent_request(
        &restarted,
        &alice,
        &bob,
        reference,
        Some(sent_request_document(&alice, &bob, reference)),
    )
    .await;
    let found_before_signing = restarted
        .test_dashpay()
        .send_public_with_evidence(&alice, &bob, again, &alice_signer, &alice_crypto)
        .await
        .unwrap();
    assert_matches!(&found_before_signing.value, ContactRequestOutcome::AlreadySent(sent)
        if sent.account_reference == reference);
    assert_eq!(found_before_signing.evidence, adopted_request_evidence());

    let (_manager, holding, _, reference) =
        unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
    expect_sent_request(
        &holding,
        &alice,
        &bob,
        reference,
        Some(sent_request_document(&alice, &bob, reference)),
    )
    .await;
    let settled = holding
        .test_dashpay()
        .send_public_with_evidence(&alice, &bob, again, &alice_signer, &alice_crypto)
        .await
        .unwrap();
    assert_matches!(&settled.value, ContactRequestOutcome::AlreadySent(sent)
        if sent.account_reference == reference);
    assert_eq!(settled.evidence, adopted_request_evidence());
}

/// A first request to a contact who has one from another device: the read of the sender's
/// requests that the send starts with finds it on Platform, and the send says that it was adopted
/// from there. The next send reads nothing new and answers from the wallet's record, with no step.
#[tokio::test]
async fn should_say_a_request_its_own_read_of_the_senders_requests_found_was_adopted() {
    use dash_sdk::drive::query::{WhereClause, WhereOperator};

    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let reference = 7 | (2 << 28);
    let (_manager, wallet) = alice_with(&alice, &bob).await;
    expect_sent_requests(
        &wallet,
        &alice,
        vec![sent_request_document(&alice, &bob, reference)],
    )
    .await;
    // The second call reads again from ten minutes before the one it knows, and finds nothing
    let mut later = sent_requests_query(&alice);
    later.where_clauses.push(WhereClause {
        field: "$createdAt".to_string(),
        operator: WhereOperator::GreaterThan,
        value: Value::U64(BLOCK_TIME_MS - 600_000),
    });
    (*wallet.identity().core.sdk)
        .clone()
        .mock()
        .expect_fetch_many::<Identifier, Document, _, Documents>(later, Some(Documents::new()))
        .await
        .unwrap();
    let view = wallet.test_dashpay();
    let first = ContactRequestIntent::First;

    let read_now = view
        .send_public_with_evidence(&alice, &bob, first, &alice_signer, &alice_crypto)
        .await
        .unwrap();
    assert_matches!(&read_now.value, ContactRequestOutcome::AlreadySent(sent)
        if sent.account_reference == reference);
    assert_eq!(read_now.evidence, adopted_request_evidence());

    let tracked = view
        .send_public_with_evidence(&alice, &bob, first, &alice_signer, &alice_crypto)
        .await
        .unwrap();
    assert_matches!(&tracked.value, ContactRequestOutcome::AlreadySent(sent)
        if sent.account_reference == reference);
    assert_eq!(tracked.evidence, WriteEvidence::none());
}

/// A send's look for its request finds one on Platform, and a sync beside it tracks a newer
/// request to the contact before the send records what it found. The send answers with the newer
/// one, which the wallet keeps, and its evidence has no step: this call read the older request,
/// not the one it returns. Where nothing came in between, the request found is returned as
/// adopted.
#[tokio::test]
async fn should_not_call_a_newer_request_adopted_when_the_send_read_an_older_one() {
    use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;

    let (alice, bob) = participants();
    let alice_crypto = crypto_for(ALICE_PHRASE);
    let xpub = alice_crypto
        .receiving_xpub(&"m/9'/1'/15'/0'".parse::<DerivationPath>().unwrap())
        .await
        .unwrap();
    let found = public_request(&alice, &bob, 7);
    let newer = public_request(&alice, &bob, 7 + (1 << ACCOUNT_REFERENCE_VERSION_SHIFT));

    let manager = manager_on(Arc::new(NoPersistence)).await;
    let wallet = create_holding(&manager, ALICE_PHRASE, &alice).await;
    // The sync's record, made after the send's read returned and before the send records
    track_sent(&wallet, newer.clone()).await;
    let superseded = wallet
        .test_dashpay()
        .adopt_request_found_on_platform(&alice.id(), &bob.id(), found.clone(), 0, xpub)
        .await
        .unwrap();
    assert_eq!(
        superseded,
        Written {
            value: ContactRequestOutcome::AlreadySent(newer),
            evidence: WriteEvidence::none(),
        }
    );

    let manager = manager_on(Arc::new(NoPersistence)).await;
    let wallet = create_holding(&manager, ALICE_PHRASE, &alice).await;
    let adopted = wallet
        .test_dashpay()
        .adopt_request_found_on_platform(&alice.id(), &bob.id(), found.clone(), 0, xpub)
        .await
        .unwrap();
    assert_eq!(
        adopted,
        Written {
            value: ContactRequestOutcome::AlreadySent(found),
            evidence: adopted_request_evidence(),
        }
    );
}

/// A read vouches for the request it returned and for no other: one to another contact, with
/// another account reference or of the other kind is not the request read, though a public and a
/// private request to one contact can share everything else.
#[test]
fn should_take_only_the_request_a_read_returned_for_the_one_it_found() {
    use crate::wallet::identity::network::contact_requests::{
        is_the_request_read, SentRequestsRead,
    };

    let (alice, bob) = participants();
    let read = public_request(&alice, &bob, 7);
    let mut refreshed = read.clone();
    refreshed.encrypted_account_label = Some(vec![1; 48]);
    let mut private = read.clone();
    private.core_height_created_at = 0;
    assert!(private.came_privately() && !read.came_privately());

    assert!(is_the_request_read(&read, &read));
    assert!(is_the_request_read(&read, &refreshed));
    assert!(!is_the_request_read(&read, &private), "the other kind");
    assert!(!is_the_request_read(
        &read,
        &public_request(&alice, &bob, 8)
    ));
    assert!(!is_the_request_read(
        &read,
        &public_request(&bob, &alice, 7)
    ));

    // A read of the public documents that returned the public request does not make a private
    // request with its reference one this call found
    let swept = SentRequestsRead::default().and(Some(read.clone()));
    assert!(swept.found(&read));
    assert!(!swept.found(&private));
    assert!(!SentRequestsRead::default().found(&read));
}

/// A private reply asked for while a public reply to the contact had no proved outcome: the
/// settle the send starts with finds the public reply on Platform and records it, and the send
/// answers with it. That read is this call's, so the reply is reported as adopted from Platform,
/// as a public send reports the same settle. A reply the wallet tracked before the call, with
/// nothing to settle, has no step.
#[tokio::test]
async fn should_say_a_public_reply_its_settle_found_was_adopted_when_replying_privately() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let from_bob = public_request(&bob, &alice, 3);

    let (_manager, settling, _, reference) =
        unconfirmed_public_request(&alice, &bob, &alice_signer, &alice_crypto).await;
    expect_sent_request(
        &settling,
        &alice,
        &bob,
        reference,
        Some(sent_request_document(&alice, &bob, reference)),
    )
    .await;
    let settled = settling
        .test_dashpay()
        .send_private_reply(
            &from_bob,
            ShieldedAddressChoice::Give,
            &alice_signer,
            &alice_crypto,
            no_payment,
        )
        .await
        .unwrap();
    assert_eq!(settled.value, ReplyOutcome::AlreadyReplied);
    assert_eq!(settled.evidence, adopted_request_evidence());

    let (_manager, tracking) = alice_with(&alice, &bob).await;
    track_sent(&tracking, public_request(&alice, &bob, 7)).await;
    let tracked = tracking
        .test_dashpay()
        .send_private_reply(
            &from_bob,
            ShieldedAddressChoice::Give,
            &alice_signer,
            &alice_crypto,
            no_payment,
        )
        .await
        .unwrap();
    assert_eq!(tracked.value, ReplyOutcome::AlreadyReplied);
    assert_eq!(tracked.evidence, WriteEvidence::none());
}

/// A send answered from what the wallet tracks as sent holds no result of a wait, and its
/// evidence has no step. The value still says that the request was sent before.
#[tokio::test]
async fn should_hold_no_step_for_a_public_request_the_wallet_tracked_as_sent() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, wallet) = alice_with(&alice, &bob).await;
    let request = public_request(&alice, &bob, 7);
    track_sent(&wallet, request.clone()).await;

    let answer = wallet
        .test_dashpay()
        .send_public_with_evidence(
            &alice,
            &bob,
            ContactRequestIntent::First,
            &alice_signer,
            &alice_crypto,
        )
        .await
        .unwrap();

    assert_eq!(
        answer,
        Written {
            value: ContactRequestOutcome::AlreadySent(request),
            evidence: WriteEvidence::none(),
        }
    );
}

/// An accept of a request whose reply the wallet tracks already sends nothing: the contact comes
/// back with evidence that has no step.
#[tokio::test]
async fn should_hold_no_step_for_an_accept_that_sent_no_reply() {
    let (alice, bob) = participants();
    let bob_crypto = crypto_for(BOB_PHRASE);
    let bob_signer = signer(BOB_PHRASE, &bob);
    let incoming = public_request(&alice, &bob, 3);
    let (_manager, wallet) = bob_with(&alice, &bob, vec![]).await;
    track_incoming(&wallet, &incoming).await;
    track_sent(&wallet, public_request(&bob, &alice, 4)).await;

    let accepted = wallet
        .test_dashpay()
        .accept_contact_request_with_external_signer(
            &incoming,
            ShieldedAddressChoice::Give,
            &bob_signer,
            &bob_crypto,
        )
        .await
        .unwrap();

    assert_eq!(accepted.value.contact.contact_identity_id, alice.id());
    assert_eq!(accepted.value.missing_shielded_address, None);
    assert_eq!(accepted.evidence, WriteEvidence::none());
}

/// A private request the wallet tracks as sent is answered without a payment: the evidence has
/// no step, and the value says that the request was sent before.
#[tokio::test]
async fn should_hold_no_step_for_a_private_request_the_wallet_tracked_as_sent() {
    let (alice, bob, alice_crypto, alice_signer) = signing_pair();
    let (_manager, wallet) = alice_with(&alice, &bob).await;
    let request = public_request(&alice, &bob, 7);
    track_sent(&wallet, request.clone()).await;

    let answer = wallet
        .test_dashpay()
        .send_private_contact_request(
            &alice.id(),
            &bob.id(),
            ContactRequestIntent::First,
            ShieldedAddressChoice::Give,
            None,
            AutoAcceptProofSource::None,
            &alice_signer,
            &alice_crypto,
            no_payment,
        )
        .await
        .unwrap();

    assert_eq!(
        answer,
        Written {
            value: ContactRequestOutcome::AlreadySent(request),
            evidence: WriteEvidence::none(),
        }
    );
}

/// The seed provider of these tests holds no key of a key exchange. An accept through a key
/// exchange that adopts a reply sent before never asks for one: it pays for nothing, so nothing
/// is sealed, signed or routed.
#[cfg(feature = "shielded")]
#[async_trait::async_trait]
impl crate::KeyExchangeCryptoProvider for SeedCryptoProvider {
    async fn contact_request_v2_keys(
        &self,
        _identity_index: u32,
    ) -> Result<platform_encryption::ContactRequestV2Keys, PlatformWalletError> {
        panic!("no request is made")
    }

    async fn contact_request_v2_address_roots(
        &self,
        _account: u32,
        _own_id: &Identifier,
        _contact_id: &Identifier,
        _version: u32,
    ) -> Result<[[u8; 32]; 16], PlatformWalletError> {
        panic!("no request is made")
    }

    async fn key_exchange_row(
        &self,
        _identity_index: u32,
        _identity_id: &Identifier,
    ) -> Result<u8, PlatformWalletError> {
        panic!("nothing is routed")
    }

    async fn open_key_exchange_recovery(
        &self,
        _identity_index: u32,
        _entry: &[u8],
    ) -> Result<Option<zeroize::Zeroizing<[u8; 32]>>, PlatformWalletError> {
        panic!("nothing is opened")
    }

    async fn key_exchange_decapsulate(
        &self,
        _identity_index: u32,
        _key: &IdentityPublicKey,
        _kem_ciphertext: &[u8; platform_encryption::KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
    ) -> Result<crate::KeyExchangeDecapsulation, PlatformWalletError> {
        panic!("nothing is decapsulated")
    }

    async fn key_exchange_wrapping_key(
        &self,
    ) -> Result<crate::KeyExchangeWrappingKey, PlatformWalletError> {
        panic!("nothing is wrapped")
    }

    async fn store_key_exchange_wrapping_key(
        &self,
        _key: &[u8; 32],
    ) -> Result<(), PlatformWalletError> {
        panic!("nothing is wrapped")
    }
}

#[cfg(feature = "shielded")]
#[async_trait::async_trait]
impl crate::KeyExchangeWriterCryptoProvider for SeedCryptoProvider {
    async fn seal_key_exchange_recovery(
        &self,
        _identity_index: u32,
        _kem_ciphertext: &[u8; platform_encryption::KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
        _shared_secret: &[u8; platform_encryption::KEY_EXCHANGE_SHARED_SECRET_LEN],
    ) -> Result<[u8; platform_encryption::KEY_EXCHANGE_RECOVERY_LEN], PlatformWalletError> {
        panic!("nothing is sealed")
    }

    async fn sign_key_exchange(
        &self,
        _identity_index: u32,
        _key: &IdentityPublicKey,
        _message: &[u8; 32],
    ) -> Result<crate::KeyExchangeSignature, PlatformWalletError> {
        panic!("nothing is signed")
    }
}

/// The parts of an accept through a key exchange that an accept which pays for nothing never
/// uses: a coordinator with an empty store, and a prover that proves nothing.
#[cfg(feature = "shielded")]
mod accept_through_a_key_exchange {
    use super::*;
    use dpp::shielded::builder::OrchardProver;
    use grovedb_commitment_tree::ProvingKey;

    struct NoProver;
    impl OrchardProver for NoProver {
        fn proving_key(&self) -> &ProvingKey {
            panic!("nothing is proved: the accept pays for nothing")
        }
    }

    /// Bob's wallet, restored from its seed, holding the request Alice sent him and none of
    /// his own public requests yet, with what [`accept`] needs beside it.
    async fn restored_bob() -> (
        PlatformWalletManager<NoPersistence>,
        Arc<PlatformWallet>,
        Identity,
        Identity,
        ContactRequest,
    ) {
        let (alice, bob) = participants();
        let (entry, received) = alice_to_bob([0x55; 43]).await;
        let (manager, restored) = bob_with(&alice, &bob, vec![entry]).await;
        restored
            .test_dashpay()
            .scan_four(&crypto_for(BOB_PHRASE))
            .await;
        (manager, restored, alice, bob, received)
    }

    /// `PlatformWallet::accept_contact_request_v2` for `received`, on a coordinator that is
    /// never paid from.
    async fn accept(
        wallet: &PlatformWallet,
        received: &ContactRequest,
    ) -> WalletResult<Written<EstablishedContact>> {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("tree.sqlite");
        let coordinator = Arc::new(NetworkShieldedCoordinator::new(
            fixtures::mock_sdk(),
            Network::Testnet,
            db_path.clone(),
            fixtures::open_store(&db_path),
        ));
        wallet
            .accept_contact_request_v2(
                &coordinator,
                &seed(BOB_PHRASE),
                0,
                received,
                &crypto_for(BOB_PHRASE),
                NoProver,
            )
            .await
    }

    /// Bob answered Alice in public from another device, and this wallet has not read his
    /// public requests yet. The accept reads them before it would pay for a reply, finds that
    /// one, and adopts it: its evidence names the public request's step and says that it was
    /// adopted from Platform, because this call's own read returned it. Nothing is paid.
    #[tokio::test]
    async fn should_say_a_public_reply_its_own_read_returned_was_adopted() {
        let (_manager, restored, alice, bob, received) = restored_bob().await;
        expect_sent_requests(
            &restored,
            &bob,
            vec![sent_request_document(&bob, &alice, 7)],
        )
        .await;

        let accepted = accept(&restored, &received).await.expect("accepted");

        assert_eq!(accepted.value.contact_identity_id, alice.id());
        assert_eq!(accepted.value.outgoing_request.account_reference, 7);
        assert!(!accepted.value.outgoing_request.came_privately());
        assert_eq!(accepted.evidence, adopted_request_evidence());
    }

    /// The same reply, which the wallet tracked before the call: this call's read of Bob's
    /// public requests returns nothing new, so the accept adopts what it tracks and holds no
    /// step. Nothing is paid.
    #[tokio::test]
    async fn should_hold_no_step_for_a_reply_the_wallet_tracked_before_the_accept() {
        let (_manager, restored, alice, bob, received) = restored_bob().await;
        track_sent(&restored, public_request(&bob, &alice, 7)).await;
        expect_sent_requests(&restored, &bob, vec![]).await;

        let accepted = accept(&restored, &received).await.expect("accepted");

        assert_eq!(accepted.value.contact_identity_id, alice.id());
        assert_eq!(accepted.value.outgoing_request.account_reference, 7);
        assert_eq!(accepted.evidence, WriteEvidence::none());
    }
}
