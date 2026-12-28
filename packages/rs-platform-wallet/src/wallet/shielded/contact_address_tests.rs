//! The shielded address a contact request carries, as the identity wallet derives it
//! from the sending identity's shielded account once the send has proved the
//! identity's slot through its crypto provider.

use crate::test_support::prelude::*;
use std::sync::Mutex;

use dpp::{
    dashcore::crypto::ecdsa::EcdsaSecretKey, data_contracts::SystemDataContract,
    system_data_contracts::load_system_data_contract,
};
use key_wallet::bip32::{DerivationPath, ExtendedPrivKey, ExtendedPubKey};
use secp256k1::PublicKey;
use tokio::sync::RwLock;

use super::viewing_key_bind_tests::{
    coordinator_at, seed_master_key, seed_post_quantum_master_key, temp_dir, CapturingPersistence,
};
use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
use crate::wallet::{
    identity::{
        network::{
            derive_identity_auth_key_hash_from_master,
            master_key_lookup_test_support::{bip32_identity, expect_index_lookups},
            ContactCryptoProvider, ContactInfoOpened, ContactInfoSealed, IdentityDiscoveryOptions,
            SeedCryptoProvider, MASTER_KEY_INDEX,
        },
        state::manager::NewIdentityKeyOrigin,
    },
    shielded::{
        shielded_identity_account_index, AccountViewingKeys, NetworkShieldedCoordinator,
        SubwalletId,
    },
};
use dash_sdk::platform::identity_keys::{master_key_hash_of_type, MasterKeyHash};

const IDENTITY_INDEX: u32 = 2;
const BOB: [u8; 32] = [0x22; 32];
const CAROL: [u8; 32] = [0x33; 32];
const ACCOUNT_REFERENCE: u32 = 0x0123_4567;

async fn fixture(
    tag: &str,
    contract_protocol_version: u32,
    bind: bool,
) -> (PlatformWallet, [u8; 64], Identifier) {
    if bind {
        let bound = bound_fixture(tag, contract_protocol_version).await;
        return (bound.wallet, bound.seed, bound.id);
    }
    let (wallet, seed, id, _) = unbound_fixture(tag, contract_protocol_version).await;
    (wallet, seed, id)
}

/// A wallet whose shielded side was bound while it held one identity, at [`IDENTITY_INDEX`]. The
/// coordinator is kept: a wallet binds more accounts only while it lives.
struct BoundFixture {
    wallet: PlatformWallet,
    seed: [u8; 64],
    id: Identifier,
    coordinator: Arc<NetworkShieldedCoordinator>,
    persistence: Arc<CapturingPersistence>,
}

async fn bound_fixture(tag: &str, contract_protocol_version: u32) -> BoundFixture {
    let (wallet, seed, id, persistence) = unbound_fixture(tag, contract_protocol_version).await;
    let coordinator = coordinator_at(&temp_dir(tag));
    wallet
        .bind_shielded(&seed[..], &[0], &coordinator)
        .await
        .unwrap();
    BoundFixture {
        wallet,
        seed,
        id,
        coordinator,
        persistence,
    }
}

impl BoundFixture {
    /// Records an identity at `slot` as a registration does, with the MASTER key of `key_slot`.
    async fn register(&self, id: Identifier, slot: u32, key_slot: u32) {
        let mut wm = self.wallet.wallet_manager().write().await;
        wm.info_mut(&self.wallet.wallet_id())
            .identity_manager
            .record_new_identity(
                identity(id, &self.seed, key_slot),
                slot,
                self.wallet.wallet_id(),
                NewIdentityKeyOrigin::unrecorded(),
                "test",
                self.wallet.persister(),
            );
    }

    /// The address of the account of `slot` for Bob, from the seed.
    fn expected_address(&self, id: &Identifier, slot: u32) -> [u8; 43] {
        let account = shielded_identity_account_index(slot).unwrap();
        fixtures::orchard_keys(&self.seed, account)
            .viewing_keys()
            .contact_address(id.as_bytes(), &BOB, u64::from(ACCOUNT_REFERENCE))
            .to_raw_address_bytes()
    }

    async fn send_address<C: ContactCryptoProvider + Sync>(
        &self,
        id: &Identifier,
        crypto: &C,
    ) -> WalletResult<Option<[u8; 43]>> {
        self.wallet
            .identity()
            .contact_shielded_address(id, &Identifier::from(BOB), ACCOUNT_REFERENCE, crypto)
            .await
            .map(|derived| derived.map(|derived| derived.address))
    }

    async fn watched_accounts(&self) -> BTreeSet<u32> {
        self.coordinator
            .registered_subwallets()
            .await
            .into_iter()
            .map(|id| id.account_index)
            .collect()
    }

    /// The accounts whose viewing key was given to the store.
    fn stored_accounts(&self) -> BTreeSet<u32> {
        self.stored_viewing_keys().into_keys().collect()
    }

    fn stored_viewing_keys(&self) -> BTreeMap<u32, Vec<u8>> {
        self.persistence
            .stored
            .lock()
            .unwrap()
            .iter()
            .filter_map(|changeset| changeset.shielded.as_ref())
            .flat_map(|shielded| &shielded.viewing_keys)
            .map(|(id, key)| (id.account_index, key.clone()))
            .collect()
    }
}

async fn unbound_fixture(
    tag: &str,
    contract_protocol_version: u32,
) -> (
    PlatformWallet,
    [u8; 64],
    Identifier,
    Arc<CapturingPersistence>,
) {
    let phrase = crate::test_support::MESSAGE_SIGNING_TEST_MNEMONIC;
    let seed = key_wallet::Mnemonic::from_phrase(phrase)
        .unwrap()
        .to_seed("");
    let (wallet_manager, wallet_id, _, _) =
        crate::test_support::mnemonic_wallet_manager(phrase).await;
    let generation = wallet_manager
        .read()
        .await
        .info(&wallet_id)
        .generation
        .clone();
    let spv = Arc::new(crate::spv::SpvRuntime::new(
        Arc::clone(&wallet_manager),
        Arc::new(crate::events::PlatformEventManager::new(Vec::new())),
    ));
    let mock_dir = temp_dir(tag);
    std::fs::create_dir_all(&mock_dir).unwrap();
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_dump_dir(&mock_dir)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let contract = load_system_data_contract(
        SystemDataContract::Dashpay,
        PlatformVersion::get(contract_protocol_version).unwrap(),
    )
    .unwrap();
    sdk.mock()
        .expect_fetch(SystemDataContract::Dashpay.id(), Some(contract))
        .await
        .unwrap();
    let persistence = Arc::new(CapturingPersistence::default());
    let wallet = PlatformWallet::new(
        Arc::new(sdk),
        wallet_id,
        wallet_manager,
        generation,
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(crate::changeset::CommitQueue::new(persistence.clone())),
        Arc::new(crate::broadcaster::SpvBroadcaster::new(spv)),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
    );
    let id = Identifier::from([0x66; 32]);
    {
        let mut wm = wallet.wallet_manager().write().await;
        wm.info_mut(&wallet.wallet_id())
            .identity_manager
            .add_identity(
                identity(id, &seed[..], IDENTITY_INDEX),
                IDENTITY_INDEX,
                wallet.wallet_id(),
                wallet.persister(),
            )
            .unwrap();
    }
    (wallet, *seed, id, persistence)
}

fn identity(id: Identifier, seed: &[u8], key_slot: u32) -> Identity {
    fixtures::identity(id, seed_master_key(seed, key_slot))
}

async fn add_back(
    wallet_manager: &RwLock<WalletManager<PlatformWalletInfo>>,
    wallet_id: &WalletId,
    persister: &WalletPersister,
    id: Identifier,
    seed: &[u8],
    slot: u32,
    key_slot: u32,
) {
    let mut wm = wallet_manager.write().await;
    let manager = &mut wm.info_mut(wallet_id).identity_manager;
    manager.remove_identity(&id, persister).unwrap();
    manager
        .add_identity(identity(id, seed, key_slot), slot, *wallet_id, persister)
        .unwrap();
}

/// Puts the identity back at `slot` with only `public_keys`.
async fn add_back_with_keys(
    wallet: &PlatformWallet,
    id: Identifier,
    slot: u32,
    public_keys: BTreeMap<dpp::identity::KeyID, IdentityPublicKey>,
) {
    let mut wm = wallet.wallet_manager().write().await;
    let manager = &mut wm.info_mut(&wallet.wallet_id()).identity_manager;
    manager.remove_identity(&id, wallet.persister()).unwrap();
    manager
        .add_identity(
            fixtures::identity(id, public_keys),
            slot,
            wallet.wallet_id(),
            wallet.persister(),
        )
        .unwrap();
}

fn own_provider(seed: &[u8; 64]) -> SeedCryptoProvider {
    SeedCryptoProvider::from_seed(*seed, Network::Testnet)
}

async fn address_for<C: ContactCryptoProvider + Sync>(
    wallet: &PlatformWallet,
    owner: &Identifier,
    to: [u8; 32],
    account_reference: u32,
    crypto: &C,
) -> Option<[u8; 43]> {
    wallet
        .identity()
        .contact_shielded_address(owner, &Identifier::from(to), account_reference, crypto)
        .await
        .expect("the address is derived or left out")
        .map(|derived| derived.address)
}

type BoundKeys = Arc<RwLock<Option<BTreeMap<u32, AccountViewingKeys>>>>;

/// What [`SlotProvider`] does when it is asked for a public key, before it answers.
enum OnDerive {
    Answer,
    Fail,
    SeedMissing,
    Replace {
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        persister: WalletPersister,
        id: Identifier,
        seed: [u8; 64],
        slot: u32,
        key_slot: u32,
    },
    ReplaceKeys {
        keys: BoundKeys,
        account: u32,
        with: Option<AccountViewingKeys>,
    },
}

/// A seed provider that does [`OnDerive`] when asked for a public key: the one wait in which the
/// derivation of the address holds no wallet-manager lock and has already read the identity's slot.
struct SlotProvider {
    inner: SeedCryptoProvider,
    on_derive: Mutex<Option<OnDerive>>,
    viewing_keys: ViewingKeys,
    /// The accounts each request for viewing keys asked for.
    asked: Mutex<Vec<Vec<u32>>>,
}

/// How [`SlotProvider`] answers when it is asked for viewing keys.
enum ViewingKeys {
    OfTheSeed,
    OfAnotherSeed,
    /// As a provider that derives none, which is refused as the trait's default refuses.
    Unsupported,
    /// As the apps' provider when the host has no recovery phrase to give.
    SeedMissing,
    /// Once the wallet was bound again, in the same wait.
    AfterABindOf(PlatformWallet, Arc<NetworkShieldedCoordinator>, [u8; 64]),
    /// Once the wallet was removed, in the same wait.
    AfterTheRemovalOf(PlatformWallet, Arc<NetworkShieldedCoordinator>),
}

fn seed_missing() -> PlatformWalletError {
    PlatformWalletError::Sdk(dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(
        format!("{SIGNER_KEY_UNAVAILABLE_PREFIX}mnemonic not found"),
    )))
}

fn reports_a_missing_seed<T>(result: &WalletResult<T>) -> bool {
    matches!(result, Err(PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
        dpp::ProtocolError::Generic(message)
    ))) if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX))
}

impl SlotProvider {
    fn new(seed: &[u8; 64], on_derive: OnDerive) -> Self {
        Self {
            inner: own_provider(seed),
            on_derive: Mutex::new(Some(on_derive)),
            viewing_keys: ViewingKeys::OfTheSeed,
            asked: Mutex::default(),
        }
    }

    fn giving(seed: &[u8; 64], viewing_keys: ViewingKeys) -> Self {
        Self {
            viewing_keys,
            ..Self::new(seed, OnDerive::Answer)
        }
    }

    fn asked(&self) -> Vec<Vec<u32>> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl ContactCryptoProvider for SlotProvider {
    async fn receiving_xpub(&self, path: &DerivationPath) -> WalletResult<ExtendedPubKey> {
        let on_derive = self.on_derive.lock().unwrap().take();
        match on_derive {
            None | Some(OnDerive::Answer) => {}
            Some(OnDerive::Fail) => {
                return Err(PlatformWalletError::InvalidIdentityData(
                    "the seed is not available".to_string(),
                ));
            }
            Some(OnDerive::SeedMissing) => return Err(seed_missing()),
            Some(OnDerive::Replace {
                wallet_manager,
                wallet_id,
                persister,
                id,
                seed,
                slot,
                key_slot,
            }) => {
                add_back(
                    &wallet_manager,
                    &wallet_id,
                    &persister,
                    id,
                    &seed,
                    slot,
                    key_slot,
                )
                .await;
            }
            Some(OnDerive::ReplaceKeys {
                keys,
                account,
                with,
            }) => {
                let mut bound = keys.write().await;
                let bound = bound.as_mut().unwrap();
                match with {
                    Some(with) => {
                        bound.insert(account, with);
                    }
                    None => {
                        bound.remove(&account);
                    }
                }
            }
        }
        self.inner.receiving_xpub(path).await
    }

    async fn shielded_viewing_keys(
        &self,
        network: Network,
        accounts: &[u32],
    ) -> WalletResult<Vec<[u8; 96]>> {
        self.asked.lock().unwrap().push(accounts.to_vec());
        match &self.viewing_keys {
            ViewingKeys::OfTheSeed => {}
            ViewingKeys::OfAnotherSeed => {
                return SeedCryptoProvider::from_seed([0x42; 64], Network::Testnet)
                    .shielded_viewing_keys(network, accounts)
                    .await;
            }
            ViewingKeys::Unsupported => {
                return Err(PlatformWalletError::ShieldedKeyDerivation(
                    "unsupported".to_string(),
                ));
            }
            ViewingKeys::SeedMissing => return Err(seed_missing()),
            ViewingKeys::AfterABindOf(wallet, coordinator, seed) => {
                wallet.bind_shielded(seed, &[0], coordinator).await.unwrap();
            }
            ViewingKeys::AfterTheRemovalOf(wallet, coordinator) => {
                let teardown = wallet.generation().teardown_guard().await;
                wallet.mark_shielded_detached();
                coordinator.unregister_wallet(wallet.wallet_id()).await;
                drop(teardown);
            }
        }
        self.inner.shielded_viewing_keys(network, accounts).await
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
    ) -> WalletResult<ContactInfoSealed> {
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
    ) -> WalletResult<ContactInfoOpened> {
        self.inner
            .contact_info_open(
                root_path,
                derivation_index,
                enc_to_user_id,
                private_data_blob,
            )
            .await
    }
}

#[tokio::test]
async fn should_give_a_contact_the_address_of_the_identity_account_with_no_preparation() {
    let (wallet, seed, id) = fixture("contact_address_unprepared", 15, true).await;
    let crypto = own_provider(&seed);
    assert_eq!(wallet.prepared_shielded_identity_account(&id).await, None);

    let to_bob = address_for(&wallet, &id, BOB, ACCOUNT_REFERENCE, &crypto)
        .await
        .unwrap();

    let account = shielded_identity_account_index(IDENTITY_INDEX).unwrap();
    let keys = fixtures::orchard_keys(&seed, account).viewing_keys();
    assert_eq!(
        to_bob,
        keys.contact_address(id.as_bytes(), &BOB, u64::from(ACCOUNT_REFERENCE))
            .to_raw_address_bytes()
    );

    assert_eq!(
        address_for(&wallet, &id, BOB, ACCOUNT_REFERENCE, &crypto).await,
        Some(to_bob)
    );
    let to_carol = address_for(&wallet, &id, CAROL, ACCOUNT_REFERENCE, &crypto)
        .await
        .unwrap();
    assert_ne!(to_carol, to_bob);
    let rotated = address_for(&wallet, &id, BOB, ACCOUNT_REFERENCE + (1 << 28), &crypto)
        .await
        .unwrap();
    assert_ne!(rotated, to_bob);
}

#[tokio::test]
async fn should_send_no_address_when_the_provider_is_of_another_seed() {
    let (wallet, _, id) = fixture("contact_address_other_seed", 15, true).await;
    let other = SeedCryptoProvider::from_seed([0x42; 64], Network::Testnet);

    assert_eq!(
        address_for(&wallet, &id, BOB, ACCOUNT_REFERENCE, &other).await,
        None
    );
}

#[tokio::test]
async fn should_send_no_address_from_a_wallet_never_bound() {
    let (wallet, seed, id) = fixture("contact_address_never_bound", 15, false).await;

    assert_eq!(
        address_for(&wallet, &id, BOB, ACCOUNT_REFERENCE, &own_provider(&seed)).await,
        None
    );
}

/// An identity registered while the app runs, after the bind at its start: its account is bound by
/// its first request, as every bind does it, and the request carries the address.
#[tokio::test]
async fn should_give_the_address_of_an_identity_registered_after_the_bind() {
    let bound = bound_fixture("contact_address_registered_later", 15).await;
    let (new, slot) = (Identifier::from([0x67; 32]), IDENTITY_INDEX + 1);
    let accounts =
        [0, IDENTITY_INDEX, slot].map(|slot| shielded_identity_account_index(slot).unwrap());
    let all = BTreeSet::from([0, accounts[1], accounts[2]]);
    bound.register(new, slot, slot).await;
    assert!(!bound.watched_accounts().await.contains(&accounts[2]));

    let crypto = SlotProvider::new(&bound.seed, OnDerive::Answer);
    assert_eq!(
        bound.send_address(&new, &crypto).await.unwrap(),
        Some(bound.expected_address(&new, slot))
    );
    assert_eq!(bound.watched_accounts().await, all);
    assert_eq!(
        bound.wallet.shielded_account_indices().await,
        all.iter().copied().collect::<Vec<_>>()
    );
    assert_eq!(bound.stored_accounts(), all);

    // Bound from then on, so the provider is asked once
    assert!(bound.send_address(&new, &crypto).await.unwrap().is_some());
    assert!(bound
        .send_address(&bound.id, &crypto)
        .await
        .unwrap()
        .is_some());
    assert_eq!(crypto.asked(), [vec![0, accounts[2]]]);
}

/// Identities a restored wallet finds after its bind: the first request binds the accounts of all of
/// them, and the wallet's next start binds them without the seed.
#[tokio::test]
async fn should_give_the_address_of_an_identity_found_after_the_bind() {
    let bound = bound_fixture("contact_address_found_later", 15).await;
    let slots = [IDENTITY_INDEX + 1, IDENTITY_INDEX + 2];
    let mut sdk = bound.wallet.sdk().clone();
    let mut found = Vec::new();
    for (slot, id) in slots.into_iter().zip([0x71, 0x72]) {
        let identity = bip32_identity(&bound.seed, Network::Testnet, slot, id);
        found.push(identity.id());
        expect_index_lookups(
            &mut sdk,
            &bound.seed,
            Network::Testnet,
            slot,
            &[(KeyType::ECDSA_SECP256K1, identity)],
        )
        .await;
    }
    expect_index_lookups(
        &mut sdk,
        &bound.seed,
        Network::Testnet,
        IDENTITY_INDEX + 3,
        &[],
    )
    .await;
    let options = IdentityDiscoveryOptions {
        start_index: None,
        gap_limit: 1,
    };
    let discovered = bound
        .wallet
        .identity()
        .discover_from_seed(options, &bound.seed)
        .await
        .unwrap();
    assert_eq!(
        discovered.iter().map(Identity::id).collect::<Vec<_>>(),
        found
    );

    let crypto = SlotProvider::new(&bound.seed, OnDerive::Answer);
    for (id, slot) in found.iter().zip(slots) {
        assert_eq!(
            bound.send_address(id, &crypto).await.unwrap(),
            Some(bound.expected_address(id, slot)),
            "slot {slot}"
        );
    }
    assert_eq!(crypto.asked().len(), 1);

    let wallet_id = bound.wallet.wallet_id();
    bound.persistence.serve_viewing_keys(
        bound
            .stored_viewing_keys()
            .into_iter()
            .map(|(account, key)| (SubwalletId::new(wallet_id, account), key))
            .collect(),
    );
    assert!(bound
        .wallet
        .bind_shielded_from_persisted(&[0], &bound.coordinator)
        .await
        .unwrap());
}

/// The slot is what the seed must prove. Where it does not, the request goes without an address, and
/// no account is bound for it.
#[tokio::test]
async fn should_bind_nothing_for_an_identity_whose_slot_the_seed_does_not_prove() {
    let bound = bound_fixture("contact_address_unproved_later", 15).await;
    let (new, slot) = (Identifier::from([0x67; 32]), IDENTITY_INDEX + 1);
    bound.register(new, slot, slot + 5).await;
    let (watched, stored) = (bound.watched_accounts().await, bound.stored_accounts());

    let crypto = SlotProvider::new(&bound.seed, OnDerive::Answer);
    assert_eq!(bound.send_address(&new, &crypto).await.unwrap(), None);
    assert!(crypto.asked().is_empty());
    assert_eq!(bound.watched_accounts().await, watched);
    assert_eq!(bound.stored_accounts(), stored);
}

/// A wallet with no shielded side gives no address, and a request of it asks for no viewing key. Nor
/// does one on a network whose requests cannot carry an address.
#[tokio::test]
async fn should_bind_nothing_where_no_address_can_be_given() {
    let (wallet, seed, id) = fixture("contact_address_no_shielded_side", 15, false).await;
    let crypto = SlotProvider::new(&seed, OnDerive::Answer);
    assert_eq!(
        address_for(&wallet, &id, BOB, ACCOUNT_REFERENCE, &crypto).await,
        None
    );
    assert!(crypto.asked().is_empty());
    assert!(!wallet.is_shielded_bound().await);

    let bound = bound_fixture("contact_address_before_v3_later", 14).await;
    let (new, slot) = (Identifier::from([0x67; 32]), IDENTITY_INDEX + 1);
    bound.register(new, slot, slot).await;
    let crypto = SlotProvider::new(&bound.seed, OnDerive::Answer);
    assert_eq!(bound.send_address(&new, &crypto).await.unwrap(), None);
    assert!(crypto.asked().is_empty());
}

/// An address that could be given and could not be had is an error, not a request without one: the
/// host can tell the user, and the same request goes out with the address once the cause is gone.
#[tokio::test]
async fn should_refuse_a_request_whose_account_could_not_be_bound() {
    let bound = bound_fixture("contact_address_refused_later", 15).await;
    let (new, slot) = (Identifier::from([0x67; 32]), IDENTITY_INDEX + 1);
    bound.register(new, slot, slot).await;
    let (watched, stored) = (bound.watched_accounts().await, bound.stored_accounts());

    let unproved = SlotProvider::new(&bound.seed, OnDerive::SeedMissing);
    let refused = bound.send_address(&new, &unproved).await;
    assert!(reports_a_missing_seed(&refused), "{refused:?}");
    let missing = SlotProvider::giving(&bound.seed, ViewingKeys::SeedMissing);
    let refused = bound.send_address(&new, &missing).await;
    assert!(reports_a_missing_seed(&refused), "{refused:?}");
    let other = SlotProvider::giving(&bound.seed, ViewingKeys::OfAnotherSeed);
    assert_matches!(
        bound.send_address(&new, &other).await,
        Err(PlatformWalletError::SeedMismatch { .. })
    );
    let unsupported = SlotProvider::giving(&bound.seed, ViewingKeys::Unsupported);
    assert_matches!(
        bound.send_address(&new, &unsupported).await,
        Err(PlatformWalletError::ShieldedKeyDerivation(ref reason)) if reason == "unsupported"
    );
    *bound.persistence.refuse_stores.lock().unwrap() = Some(PersistenceErrorKind::Transient);
    let refused = bound.send_address(&new, &own_provider(&bound.seed)).await;
    assert_matches!(refused, Err(PlatformWalletError::Persistence(_)));
    *bound.persistence.refuse_stores.lock().unwrap() = None;
    assert_eq!(bound.watched_accounts().await, watched);
    assert_eq!(bound.stored_accounts(), stored);

    // What the refusal of a provider without viewing keys asks for
    bound
        .wallet
        .prepare_shielded_identity_address(&bound.seed, &new, &bound.coordinator)
        .await
        .unwrap();
    assert_eq!(
        bound.send_address(&new, &unsupported).await.unwrap(),
        Some(bound.expected_address(&new, slot))
    );
}

/// A request sent while the app still binds the wallet at its start waits for that bind: the wallet
/// has a shielded side, so a request without an address would be wrong.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_wait_for_a_first_bind_that_is_running() {
    let (wallet, seed, id, persistence) =
        unbound_fixture("contact_address_first_bind_running", 15).await;
    let coordinator = coordinator_at(&temp_dir("contact_address_first_bind_running"));
    let release = persistence.gate_next_load();
    let binder = {
        let (wallet, coordinator) = (wallet.clone(), Arc::clone(&coordinator));
        tokio::spawn(async move { wallet.bind_shielded(&seed, &[0], &coordinator).await })
    };
    persistence.gated_load_entered().await;

    let crypto = own_provider(&seed);
    let mut address = std::pin::pin!(address_for(&wallet, &id, BOB, ACCOUNT_REFERENCE, &crypto));
    assert!(futures::poll!(address.as_mut()).is_pending());

    release.send(()).unwrap();
    binder.await.unwrap().unwrap();
    assert!(address.await.is_some());
}

/// The provider can wait on the host's key store. Nothing a bind or a removal takes is held
/// meanwhile, and what they did is found after it.
#[tokio::test]
async fn should_hold_no_bind_lock_while_the_provider_derives_the_viewing_keys() {
    let (new, slot) = (Identifier::from([0x67; 32]), IDENTITY_INDEX + 1);
    let bound = bound_fixture("contact_address_bound_meanwhile", 15).await;
    bound.register(new, slot, slot).await;
    let rebinding = SlotProvider::giving(
        &bound.seed,
        ViewingKeys::AfterABindOf(
            bound.wallet.clone(),
            Arc::clone(&bound.coordinator),
            bound.seed,
        ),
    );
    let address = tokio::time::timeout(
        Duration::from_secs(60),
        bound.send_address(&new, &rebinding),
    )
    .await
    .expect("no lock is held");
    assert_eq!(address.unwrap(), Some(bound.expected_address(&new, slot)));

    let bound = bound_fixture("contact_address_removed_meanwhile", 15).await;
    bound.register(new, slot, slot).await;
    let stored = bound.stored_accounts();
    let removing = SlotProvider::giving(
        &bound.seed,
        ViewingKeys::AfterTheRemovalOf(bound.wallet.clone(), Arc::clone(&bound.coordinator)),
    );
    let refused =
        tokio::time::timeout(Duration::from_secs(60), bound.send_address(&new, &removing))
            .await
            .expect("no lock is held");
    assert_matches!(
        refused,
        Err(PlatformWalletError::WalletRemovedBeforeSend(_))
    );
    assert_eq!(bound.stored_accounts(), stored);
    assert!(bound.watched_accounts().await.is_empty());
}

#[tokio::test]
async fn should_send_no_address_where_contact_requests_cannot_carry_one() {
    let (wallet, seed, id) = fixture("contact_address_before_v3", 14, true).await;

    assert_eq!(
        address_for(&wallet, &id, BOB, ACCOUNT_REFERENCE, &own_provider(&seed)).await,
        None
    );
}

#[tokio::test]
async fn should_send_no_address_for_an_identity_the_wallet_does_not_hold() {
    let (wallet, seed, _) = fixture("contact_address_other_identity", 15, true).await;

    assert_eq!(
        address_for(
            &wallet,
            &Identifier::from([0x77; 32]),
            BOB,
            ACCOUNT_REFERENCE,
            &own_provider(&seed)
        )
        .await,
        None
    );
}

#[tokio::test]
async fn should_send_no_address_for_an_identity_added_back_without_the_proved_key() {
    let (wallet, seed, id) = fixture("contact_address_added_back", 15, true).await;
    let crypto = own_provider(&seed);
    let address = address_for(&wallet, &id, BOB, ACCOUNT_REFERENCE, &crypto).await;
    assert!(address.is_some());

    for (key_slot, expected) in [(IDENTITY_INDEX + 3, None), (IDENTITY_INDEX, address)] {
        add_back(
            wallet.wallet_manager(),
            &wallet.wallet_id(),
            wallet.persister(),
            id,
            &seed,
            IDENTITY_INDEX,
            key_slot,
        )
        .await;
        assert_eq!(
            address_for(&wallet, &id, BOB, ACCOUNT_REFERENCE, &crypto).await,
            expected
        );
    }
}

#[tokio::test]
async fn should_send_no_address_for_an_identity_replaced_while_the_address_is_derived() {
    let (wallet, seed, id) = fixture("contact_address_replaced", 15, true).await;
    let address = address_for(&wallet, &id, BOB, ACCOUNT_REFERENCE, &own_provider(&seed)).await;
    assert!(address.is_some());

    for (slot, key_slot, expected) in [
        (IDENTITY_INDEX, IDENTITY_INDEX + 3, None),
        (IDENTITY_INDEX + 1, IDENTITY_INDEX + 1, None),
        (IDENTITY_INDEX, IDENTITY_INDEX, address),
    ] {
        let replacing = SlotProvider::new(
            &seed,
            OnDerive::Replace {
                wallet_manager: Arc::clone(wallet.wallet_manager()),
                wallet_id: wallet.wallet_id(),
                persister: wallet.persister().clone(),
                id,
                seed,
                slot,
                key_slot,
            },
        );
        assert_eq!(
            address_for(&wallet, &id, BOB, ACCOUNT_REFERENCE, &replacing).await,
            expected,
            "added back at slot {slot} with the key of slot {key_slot}"
        );
        add_back(
            wallet.wallet_manager(),
            &wallet.wallet_id(),
            wallet.persister(),
            id,
            &seed,
            IDENTITY_INDEX,
            IDENTITY_INDEX,
        )
        .await;
    }
}

#[tokio::test]
async fn should_refuse_a_request_when_the_provider_cannot_read_the_seed() {
    let (wallet, seed, id) = fixture("contact_address_provider_fails", 15, true).await;
    let failing = SlotProvider::new(&seed, OnDerive::Fail);

    let derived = wallet
        .identity()
        .contact_shielded_address(&id, &Identifier::from(BOB), ACCOUNT_REFERENCE, &failing)
        .await
        .map(|derived| derived.map(|derived| derived.address));
    assert_matches!(derived, Err(PlatformWalletError::InvalidIdentityData(ref reason))
        if reason == "the seed is not available");

    let answering = SlotProvider::new(&seed, OnDerive::Answer);
    assert!(
        address_for(&wallet, &id, BOB, ACCOUNT_REFERENCE, &answering)
            .await
            .is_some()
    );
}

#[tokio::test]
async fn should_prove_a_slot_with_the_key_hash_the_seed_derives_there() {
    let (wallet, seed, id) = fixture("contact_address_key_hash", 15, false).await;
    let crypto = own_provider(&seed);
    let master = ExtendedPrivKey::new_master(Network::Testnet, &seed).unwrap();
    let key_types = [
        KeyType::ECDSA_SECP256K1,
        KeyType::ML_DSA_65_ECDSA_P384,
        KeyType::ML_DSA_65,
    ];

    for slot in [0, IDENTITY_INDEX, 7, 1000] {
        let secp256k1 = derive_identity_auth_key_hash_from_master(
            &master,
            Network::Testnet,
            slot,
            MASTER_KEY_INDEX,
        )
        .unwrap();
        let expected = key_types
            .iter()
            .map(|&key_type| MasterKeyHash {
                key_type,
                hash: if key_type == KeyType::ECDSA_SECP256K1 {
                    secp256k1
                } else {
                    master_key_hash_of_type(&seed, Network::Testnet, key_type, slot).unwrap()
                },
            })
            .collect::<Vec<_>>();
        assert_eq!(
            wallet
                .identity()
                .seed_master_key_hashes(&id, slot, &key_types, &crypto)
                .await
                .unwrap(),
            expected,
            "slot {slot}"
        );
        // A provider that keeps the trait's default derives the secp256k1 key alone, through an
        // extended public key, and leaves the post-quantum types out.
        let xpub_only = SlotProvider::new(&seed, OnDerive::Answer);
        assert_eq!(
            wallet
                .identity()
                .seed_master_key_hashes(&id, slot, &key_types, &xpub_only)
                .await
                .unwrap(),
            vec![expected[0]],
            "slot {slot}"
        );
    }
}

/// From protocol version 16 a new identity's MASTER key is post-quantum (`ML_DSA_65_ECDSA_P384`
/// in the key set the apps register). A provider backed by the seed derives it, and the
/// identity's contact requests carry the address of its account as an older identity's do. So do
/// those of an identity that registered an `ML_DSA_65` one before Platform stopped taking it. A
/// provider of extended keys alone, one of another seed, the key of another slot and the key held
/// below MASTER give none.
#[tokio::test]
async fn should_give_a_contact_the_address_of_an_identity_with_a_post_quantum_master_key() {
    for (tag, key_type) in [
        (
            "contact_address_composite_master",
            KeyType::ML_DSA_65_ECDSA_P384,
        ),
        ("contact_address_ml_dsa_65_master", KeyType::ML_DSA_65),
    ] {
        let (wallet, seed, id) = fixture(tag, 15, true).await;
        add_back_with_keys(
            &wallet,
            id,
            IDENTITY_INDEX,
            seed_post_quantum_master_key(&seed, key_type, IDENTITY_INDEX),
        )
        .await;

        let account = shielded_identity_account_index(IDENTITY_INDEX).unwrap();
        let expected = fixtures::orchard_keys(&seed, account)
            .viewing_keys()
            .contact_address(id.as_bytes(), &BOB, u64::from(ACCOUNT_REFERENCE))
            .to_raw_address_bytes();
        assert_eq!(
            address_for(&wallet, &id, BOB, ACCOUNT_REFERENCE, &own_provider(&seed)).await,
            Some(expected),
            "{key_type}"
        );
        assert_eq!(
            address_for(
                &wallet,
                &id,
                BOB,
                ACCOUNT_REFERENCE,
                &SlotProvider::new(&seed, OnDerive::Answer)
            )
            .await,
            None,
            "{key_type}"
        );
        assert_eq!(
            address_for(
                &wallet,
                &id,
                BOB,
                ACCOUNT_REFERENCE,
                &SeedCryptoProvider::from_seed([0x42; 64], Network::Testnet)
            )
            .await,
            None,
            "{key_type}"
        );

        let mut below_master = seed_post_quantum_master_key(&seed, key_type, IDENTITY_INDEX);
        let Some(IdentityPublicKey::V0(key)) = below_master.get_mut(&0) else {
            panic!("the helper builds a V0 key");
        };
        key.security_level = dpp::identity::SecurityLevel::HIGH;
        for public_keys in [
            seed_post_quantum_master_key(&seed, key_type, IDENTITY_INDEX + 3),
            below_master,
        ] {
            add_back_with_keys(&wallet, id, IDENTITY_INDEX, public_keys).await;
            assert_eq!(
                address_for(&wallet, &id, BOB, ACCOUNT_REFERENCE, &own_provider(&seed)).await,
                None,
                "{key_type}"
            );
        }
    }
}

#[tokio::test]
async fn should_derive_the_address_from_the_keys_bound_when_it_is_derived() {
    let bound = bound_fixture("contact_address_keys_replaced", 15).await;
    let (wallet, seed, id) = (&bound.wallet, bound.seed, bound.id);
    let account = shielded_identity_account_index(IDENTITY_INDEX).unwrap();
    let before = address_for(wallet, &id, BOB, ACCOUNT_REFERENCE, &own_provider(&seed))
        .await
        .unwrap();
    let other_keys = fixtures::orchard_keys(&[0x42; 64], account).viewing_keys();
    let other_address = other_keys
        .contact_address(id.as_bytes(), &BOB, u64::from(ACCOUNT_REFERENCE))
        .to_raw_address_bytes();
    assert_ne!(other_address, before);

    // One that is gone meanwhile is bound again
    for (with, expected) in [
        (Some(other_keys), Some(other_address)),
        (None, Some(before)),
    ] {
        let replacing = SlotProvider::new(
            &seed,
            OnDerive::ReplaceKeys {
                keys: Arc::clone(&wallet.shielded().keys),
                account,
                with,
            },
        );
        assert_eq!(
            address_for(wallet, &id, BOB, ACCOUNT_REFERENCE, &replacing).await,
            expected
        );
    }
}

#[tokio::test]
async fn should_never_give_an_address_of_another_seeds_account() {
    let (wallet, seed, id) = fixture("contact_address_foreign_bind", 15, false).await;
    let coordinator = coordinator_at(&temp_dir("contact_address_foreign_bind"));
    let err = wallet
        .bind_shielded(&[0x42; 64], &[0], &coordinator)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("does not belong to this wallet"),
        "{err}"
    );
    assert!(!wallet.is_shielded_bound().await);

    assert_eq!(
        address_for(&wallet, &id, BOB, ACCOUNT_REFERENCE, &own_provider(&seed)).await,
        None
    );
}
