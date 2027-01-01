//! The key exchange sync over canned counts and pages, with real entries: written by the SDK
//! (`prepare_key_exchange`), opened through a seed-free crypto provider that holds the test's
//! private keys and recovery secrets, and checked against the canned identities.

use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::emergency_switches::{
    EmergencySwitch, EmergencySwitchSnapshot, EmergencySwitchStatus, EmergencySwitchStatuses,
};
use dash_sdk::platform::key_exchange::{
    key_exchange_buckets_to_scan, prepare_key_exchange, SealedKeyExchange,
    KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
};
use dash_sdk::platform::private_document_entries::{PrivateDocumentEntries, PrivateDocumentEntry};
use dash_sdk::platform::proved_identity::ProvedIdentity;
use dpp::dashcore::key::rand::rngs::StdRng;
use dpp::dashcore::key::rand::SeedableRng;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::system_data_contracts::key_exchange_contract;
use dpp::util::{ecdsa_p384, ml_kem_768_ecdh_p384};
use platform_encryption::{
    key_exchange_bucket, key_exchange_row, open_key_exchange_recovery, AutoAcceptKey,
    KEY_EXCHANGE_BUCKETS, KEY_EXCHANGE_ENTRY_LEN,
};

use super::*;
use crate::changeset::PersistenceErrorKind;
use crate::events::{EventHandler, PlatformEventHandler};
use crate::test_support::RecordingPersister;
use crate::wallet::identity::network::{ContactInfoOpened, ContactInfoSealed, SeedCryptoProvider};
use crate::wallet::identity::{
    ExchangeWriter, PrivateContactRequestV2Contents, StoredPrivateContactRequestV2,
};
use crate::wallet::identity::{
    KeyExchangeBook, WrappedKeyExchangeSecret, WRAPPED_KEY_EXCHANGE_SECRET_LEN,
};
use crate::wallet::platform_wallet::PlatformWallet;
use crate::PlatformWalletManager;
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use key_wallet::bip32::{DerivationPath, ExtendedPubKey};
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use tokio::sync::Notify;
use tokio::time::timeout;

type KemPrivateKey = [u8; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE];
type SigningPrivateKey = [u8; ecdsa_p384::PRIVATE_KEY_SIZE];

// The write side's tests (`key_exchange_send`), which use the parties, the crypto and the
// canned source below. The steps they test are built with the `shielded` feature only.
#[cfg(feature = "shielded")]
#[path = "key_exchange_send_tests.rs"]
mod send;

pub(crate) const APPENDED_AT: TimestampMillis = 1_800_000_000_000;

/// The height [`TestSource`]'s counts are proved at unless a test changes it: past every entry.
pub(crate) const COUNTS_PROVED_AT: u64 = 500_000;

/// The seed of the wallet [`wallet_of`] makes.
const WALLET_SEED: [u8; 64] = [7; 64];

/// One party of the tests: its id, its recovery secret, its signing key (id 1) and its
/// `ML_KEM_768_ECDH_P384` keys.
pub(crate) struct Party {
    pub(crate) id: Identifier,
    pub(crate) recovery_secret: [u8; 32],
    signing_key: SigningPrivateKey,
    kem_keys: Vec<(KeyID, KemPrivateKey)>,
}

impl Party {
    pub(crate) fn new(byte: u8, kem_keys: &[(KeyID, u8)]) -> Self {
        Self {
            id: Identifier::new([byte; 32]),
            recovery_secret: [byte ^ 0x5A; 32],
            signing_key: [byte ^ 0x33; ecdsa_p384::PRIVATE_KEY_SIZE],
            kem_keys: kem_keys
                .iter()
                .map(|(id, seed)| (*id, [*seed; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE]))
                .collect(),
        }
    }

    /// The identity as the network proves it, with `disabled` keys disabled at `APPENDED_AT`.
    fn identity_with_disabled(&self, disabled: &[KeyID]) -> Identity {
        let signing_key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            key_type: KeyType::ECDSA_P384,
            read_only: false,
            data: BinaryData::new(
                ecdsa_p384::public_key_from_private_key(&self.signing_key).expect("a public key"),
            ),
            disabled_at: None,
        });
        let kem_keys = self.kem_keys.iter().map(|(id, private_key)| {
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id: *id,
                purpose: Purpose::DECRYPTION,
                security_level: SecurityLevel::MEDIUM,
                contract_bounds: Some(ContractBounds::SingleContractDocumentType {
                    id: key_exchange_contract::ID,
                    document_type_name: KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string(),
                }),
                key_type: KeyType::ML_KEM_768_ECDH_P384,
                read_only: false,
                data: BinaryData::new(
                    ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(private_key)
                        .expect("an encapsulation key"),
                ),
                disabled_at: disabled.contains(id).then_some(APPENDED_AT),
            })
        });
        Identity::V0(IdentityV0 {
            id: self.id,
            public_keys: std::iter::once(signing_key)
                .chain(kem_keys)
                .map(|key| (key.id(), key))
                .collect(),
            balance: 0,
            revision: 0,
        })
    }

    pub(crate) fn identity(&self) -> Identity {
        self.identity_with_disabled(&[])
    }

    pub(crate) fn row(&self) -> u8 {
        key_exchange_row(&self.recovery_secret, self.id.as_bytes())
    }

    pub(crate) fn column(&self) -> u8 {
        key_exchange_column(self.id.as_bytes())
    }

    /// An exchange from this party to `recipient`'s key `recipient_key_id`; the same `seed`
    /// to the same key gives the same entry.
    pub(crate) fn write_to(
        &self,
        recipient: &Party,
        recipient_key_id: KeyID,
        seed: u64,
    ) -> SealedKeyExchange {
        let mut rng = StdRng::seed_from_u64(seed);
        let prepared = prepare_key_exchange(
            &self.identity(),
            1,
            &recipient.identity(),
            recipient_key_id,
            &self.recovery_secret,
            APPENDED_AT,
            &mut rng,
        )
        .expect("prepared");
        let signature =
            ecdsa_p384::sign(prepared.signing_message(), &self.signing_key).expect("signed");
        prepared.seal(&signature).expect("sealed")
    }
}

/// The host's secure store as the tests hold it: the wrapping key it keeps, whether it is
/// locked, whether it refuses to keep a new key, and how often it was read and written.
#[derive(Default)]
pub(crate) struct TestStore {
    pub(crate) key: Option<[u8; 32]>,
    pub(crate) locked: bool,
    /// The signer does not give the keys of an identity's contact requests.
    pub(crate) withholds_request_keys: bool,
    /// The signer does not derive the addresses a contact request gives.
    pub(crate) withholds_address_roots: bool,
    /// The versions of the requests it was asked the addresses of.
    pub(crate) address_roots_asked: Vec<u32>,
    /// The signer does not give the keys of the Core accounts kept per contact.
    pub(crate) withholds_contact_accounts: bool,
    /// Answers keeping a new key as locked.
    refuses_new_keys: bool,
    /// Fails to keep a new key, unlocked: a failure of the store's own.
    fails_new_keys: bool,
    /// Run while a read is in flight, as a host locking the wallet then would.
    on_read: Option<Box<dyn FnOnce() + Send>>,
    reads: usize,
    writes: usize,
}

/// The wallet's crypto, over the test's keys: the identity at index `i` is `parties[i]`.
/// Counts its decapsulations. `seed_derives` replaces a key's private key with the one the
/// seed would derive there instead, for a key registered from another source. Its seed, which
/// the seed binding check derives from, is the wallet's unless `of_another_wallet`. Its secure
/// store starts empty and unlocked.
pub(crate) struct TestCrypto {
    recovery_secrets: BTreeMap<u32, [u8; 32]>,
    kem_keys: BTreeMap<(u32, KeyID), KemPrivateKey>,
    decapsulations: AtomicUsize,
    seed: SeedCryptoProvider,
    store: Mutex<TestStore>,
}

impl TestCrypto {
    pub(crate) fn of(parties: &[&Party]) -> Self {
        let mut crypto = Self {
            recovery_secrets: BTreeMap::new(),
            kem_keys: BTreeMap::new(),
            decapsulations: AtomicUsize::new(0),
            seed: SeedCryptoProvider::from_seed(WALLET_SEED, key_wallet::Network::Testnet),
            store: Mutex::new(TestStore::default()),
        };
        for (index, party) in parties.iter().enumerate() {
            let index = index as u32;
            crypto.recovery_secrets.insert(index, party.recovery_secret);
            for (key_id, private_key) in &party.kem_keys {
                crypto.kem_keys.insert((index, *key_id), *private_key);
            }
        }
        crypto
    }

    fn seed_derives(
        mut self,
        identity_index: u32,
        key_id: KeyID,
        private_key: KemPrivateKey,
    ) -> Self {
        self.kem_keys.insert((identity_index, key_id), private_key);
        self
    }

    fn decapsulations(&self) -> usize {
        self.decapsulations.load(Ordering::SeqCst)
    }

    /// The same keys, behind a provider that resolves another wallet's seed.
    fn of_another_wallet(mut self) -> Self {
        self.seed = SeedCryptoProvider::from_seed([8; 64], key_wallet::Network::Testnet);
        self
    }

    pub(crate) fn store(&self) -> std::sync::MutexGuard<'_, TestStore> {
        self.store.lock().unwrap()
    }
}

/// The seed binding check's half: the provider's seed, answered by a seed-backed provider.
#[async_trait::async_trait]
impl ContactCryptoProvider for TestCrypto {
    async fn receiving_xpub(
        &self,
        path: &DerivationPath,
    ) -> Result<ExtendedPubKey, PlatformWalletError> {
        // DIP-15 accounts are under m/9'/coin'/15'
        if self.store().withholds_contact_accounts && path.to_string().contains("/15'/") {
            return Err(PlatformWalletError::WalletLocked);
        }
        self.seed.receiving_xpub(path).await
    }

    async fn ecdh_shared_secret(
        &self,
        path: &DerivationPath,
        peer: &secp256k1::PublicKey,
    ) -> Result<Zeroizing<[u8; 32]>, PlatformWalletError> {
        self.seed.ecdh_shared_secret(path, peer).await
    }

    async fn export_auto_accept_private_key(
        &self,
        path: &DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError> {
        self.seed.export_auto_accept_private_key(path).await
    }

    async fn auto_accept_key(
        &self,
        path: &DerivationPath,
        owner_id: &Identifier,
    ) -> Result<AutoAcceptKey, PlatformWalletError> {
        self.seed.auto_accept_key(path, owner_id).await
    }

    async fn account_reference(
        &self,
        path: &DerivationPath,
        compact_xpub: &[u8],
        account_index: u32,
        version: u32,
    ) -> Result<u32, PlatformWalletError> {
        self.seed
            .account_reference(path, compact_xpub, account_index, version)
            .await
    }

    async fn unmask_account_reference(
        &self,
        path: &DerivationPath,
        compact_xpub: &[u8],
        account_reference: u32,
    ) -> Result<(u32, u32), PlatformWalletError> {
        self.seed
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
        self.seed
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
        self.seed
            .contact_info_open(
                root_path,
                derivation_index,
                enc_to_user_id,
                private_data_blob,
            )
            .await
    }
}

#[async_trait::async_trait]
impl KeyExchangeCryptoProvider for TestCrypto {
    async fn key_exchange_row(
        &self,
        identity_index: u32,
        identity_id: &Identifier,
    ) -> Result<u8, PlatformWalletError> {
        let secret = self
            .recovery_secrets
            .get(&identity_index)
            .expect("a secret");
        Ok(key_exchange_row(secret, identity_id.as_bytes()))
    }

    async fn contact_request_v2_keys(
        &self,
        identity_index: u32,
    ) -> Result<ContactRequestV2Keys, PlatformWalletError> {
        if self.store().withholds_request_keys {
            return Err(PlatformWalletError::WalletLocked);
        }
        let secret = self
            .recovery_secrets
            .get(&identity_index)
            .expect("a secret");
        Ok(ContactRequestV2Keys::derive(secret))
    }

    async fn contact_request_v2_address_roots(
        &self,
        account: u32,
        own_id: &Identifier,
        contact_id: &Identifier,
        version: u32,
    ) -> Result<[[u8; 32]; DASHPAY_ADDRESS_ROOTS_PER_REQUEST], PlatformWalletError> {
        {
            let mut store = self.store();
            store.address_roots_asked.push(version);
            if store.withholds_address_roots {
                return Err(PlatformWalletError::WalletLocked);
            }
        }
        self.seed
            .address_roots(account, own_id, contact_id, version)
    }

    async fn open_key_exchange_recovery(
        &self,
        identity_index: u32,
        entry: &[u8],
    ) -> Result<Option<Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>>, PlatformWalletError> {
        let secret = self
            .recovery_secrets
            .get(&identity_index)
            .expect("a secret");
        Ok(open_key_exchange_recovery(entry, secret)
            .ok()
            .map(Zeroizing::new))
    }

    async fn key_exchange_decapsulate(
        &self,
        identity_index: u32,
        key: &IdentityPublicKey,
        kem_ciphertext: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
    ) -> Result<KeyExchangeDecapsulation, PlatformWalletError> {
        self.decapsulations.fetch_add(1, Ordering::SeqCst);
        let Some(private_key) = self.kem_keys.get(&(identity_index, key.id())) else {
            return Ok(KeyExchangeDecapsulation::KeyNotHeld);
        };
        // The key-match check: the derived private key must be the registered key's.
        let derived = ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(private_key)
            .expect("an encapsulation key");
        if derived.as_slice() != key.data().as_slice() {
            return Ok(KeyExchangeDecapsulation::KeyNotHeld);
        }
        Ok(
            match ml_kem_768_ecdh_p384::decapsulate(kem_ciphertext, private_key) {
                Ok(secret) => KeyExchangeDecapsulation::Secret(secret),
                Err(_) => KeyExchangeDecapsulation::InvalidCiphertext,
            },
        )
    }

    async fn key_exchange_wrapping_key(
        &self,
    ) -> Result<KeyExchangeWrappingKey, PlatformWalletError> {
        // A host's store answers later, so two callers can be asking at once
        tokio::task::yield_now().await;
        let on_read = self.store().on_read.take();
        if let Some(on_read) = on_read {
            on_read();
        }
        let mut store = self.store();
        store.reads += 1;
        Ok(if store.locked {
            KeyExchangeWrappingKey::Locked
        } else {
            match store.key {
                Some(key) => KeyExchangeWrappingKey::Key(Zeroizing::new(key)),
                None => KeyExchangeWrappingKey::NotFound,
            }
        })
    }

    async fn store_key_exchange_wrapping_key(
        &self,
        key: &[u8; 32],
    ) -> Result<(), PlatformWalletError> {
        let mut store = self.store();
        store.writes += 1;
        if store.locked || store.refuses_new_keys {
            return Err(PlatformWalletError::WalletLocked);
        }
        if store.fails_new_keys {
            return Err(PlatformWalletError::KeyDerivation(
                "the store failed to keep the key".to_string(),
            ));
        }
        store.key = Some(*key);
        Ok(())
    }
}

/// How many pages a canned source is asked for at once.
#[derive(Default)]
pub(crate) struct PagesInFlight {
    now: AtomicUsize,
    /// Per page asked for, in the order they were, how many were in flight with it.
    with_each: Mutex<Vec<usize>>,
    /// Has the pages asked for together answer in the reverse order of their buckets. A page
    /// answers at once otherwise, before the next one is asked for.
    pub(crate) latest_first: AtomicBool,
    /// Has them answer one after the other, in the order they were asked for.
    pub(crate) one_by_one: AtomicBool,
}

/// A page asked for and not answered yet.
pub(crate) struct PageInFlight<'a>(&'a PagesInFlight);

impl Drop for PageInFlight<'_> {
    fn drop(&mut self) {
        self.0.now.fetch_sub(1, Ordering::SeqCst);
    }
}

impl PagesInFlight {
    /// Counts a page as asked for until what this gives is dropped.
    pub(crate) fn ask(&self) -> PageInFlight<'_> {
        let now = self.now.fetch_add(1, Ordering::SeqCst) + 1;
        self.with_each.lock().unwrap().push(now);
        PageInFlight(self)
    }

    /// Waits as long as the page of `bucket` takes to answer.
    pub(crate) async fn answer(&self, bucket: u8) {
        if self.latest_first.load(Ordering::SeqCst) {
            for _ in bucket..=u8::MAX {
                tokio::task::yield_now().await;
            }
        }
        if self.one_by_one.load(Ordering::SeqCst) {
            for _ in 0..self.now.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
        }
    }

    pub(crate) fn with_each(&self) -> Vec<usize> {
        self.with_each.lock().unwrap().clone()
    }
}

/// Canned proved counts, pages and identities.
pub(crate) struct TestSource {
    buckets: BTreeMap<u8, Vec<PrivateDocumentEntry>>,
    identities: BTreeMap<Identifier, Identity>,
    /// Identities too large to read whole: a whole read of one fails.
    too_large: BTreeSet<Identifier>,
    /// Identities proved to hold none of the keys an entry names.
    without_named_keys: BTreeSet<Identifier>,
    /// Identities whose every read fails, as a node that does not answer fails it.
    failing_identities: BTreeSet<Identifier>,
    /// The height of the block every identity is proved at: past every entry unless a test
    /// lowers it.
    proved_at_height: Mutex<u64>,
    /// The height the counts are proved at.
    pub(crate) counts_proved_at: Mutex<u64>,
    /// How many blocks pass once they are read.
    pub(crate) blocks_per_count: Mutex<u64>,
    /// The status of the `KeyTypeEcdsaP384` switch, proved at [`Self::cut_off_proved_at`]: not
    /// off unless a test turns it off.
    pub(crate) ecdsa_p384_switch: Mutex<EmergencySwitchStatus>,
    /// The height the signing cut-off is proved at: past every entry unless a test lowers it.
    pub(crate) cut_off_proved_at: Mutex<u64>,
    /// Whether the read of the signing cut-off fails, as a node that does not answer fails it.
    pub(crate) failing_cut_off: Mutex<bool>,
    /// How many times the signing cut-off was read.
    pub(crate) cut_off_reads: AtomicUsize,
    page_size: usize,
    /// A bucket and a position whose page fails, as a node that does not answer fails it.
    pub(crate) failing_page: Mutex<Option<(u8, u64)>>,
    pages_read: Mutex<Vec<(u8, u64)>>,
    /// Per bucket, how many of its entries the node serving pages holds: a node behind the one
    /// that counted serves the rest as empty pages.
    served_below: Mutex<BTreeMap<u8, usize>>,
    /// A bucket and a position whose page, read once, never answers: a node that hangs, for a
    /// sync to be dropped while it waits.
    pub(crate) stall_page: Mutex<Option<(u8, u64)>>,
    /// Notified when a read reaches [`Self::stall_page`].
    pub(crate) stall_entered: Notify,
    /// Run once when the page of a bucket from a position is read, as another task's work
    /// would while the read is outstanding.
    pub(crate) on_page: Mutex<Option<OnPage>>,
    pub(crate) in_flight: PagesInFlight,
}

/// A bucket and a position, and what runs when the page there is read.
pub(crate) type OnPage = ((u8, u64), Box<dyn FnOnce() + Send>);

impl TestSource {
    pub(crate) fn new(identities: &[&Party]) -> Self {
        Self {
            buckets: BTreeMap::new(),
            too_large: BTreeSet::new(),
            without_named_keys: BTreeSet::new(),
            failing_identities: BTreeSet::new(),
            identities: identities
                .iter()
                .map(|party| (party.id, party.identity()))
                .collect(),
            proved_at_height: Mutex::new(1_000_000),
            counts_proved_at: Mutex::new(COUNTS_PROVED_AT),
            blocks_per_count: Mutex::new(0),
            ecdsa_p384_switch: Mutex::new(EmergencySwitchStatus::default()),
            cut_off_proved_at: Mutex::new(1_000_000),
            failing_cut_off: Mutex::new(false),
            cut_off_reads: AtomicUsize::new(0),
            page_size: 100,
            failing_page: Mutex::new(None),
            pages_read: Mutex::new(Vec::new()),
            served_below: Mutex::new(BTreeMap::new()),
            stall_page: Mutex::new(None),
            stall_entered: Notify::new(),
            on_page: Mutex::new(None),
            in_flight: PagesInFlight::default(),
        }
    }

    fn append(&mut self, bucket: u8, data: Vec<u8>) {
        let entries = self.buckets.entry(bucket).or_default();
        let position = entries.len() as u64;
        entries.push(PrivateDocumentEntry {
            position,
            block_height: 1_000 + position,
            block_time_ms: APPENDED_AT,
            data,
        });
    }

    pub(crate) fn append_exchange(&mut self, sealed: &SealedKeyExchange) {
        self.append(sealed.bucket, sealed.entry.clone());
    }

    /// [`Self::append_exchange`] in the block at `block_height`.
    #[cfg(feature = "shielded")]
    pub(crate) fn append_exchange_at(&mut self, sealed: &SealedKeyExchange, block_height: u64) {
        self.append_exchange(sealed);
        let entries = self.buckets.get_mut(&sealed.bucket).expect("just appended");
        entries.last_mut().expect("just appended").block_height = block_height;
    }

    /// An entry no key opens.
    pub(crate) fn append_noise(&mut self, bucket: u8) {
        self.append(bucket, vec![0xEE; KEY_EXCHANGE_ENTRY_LEN]);
    }

    fn pages_read(&self) -> Vec<(u8, u64)> {
        self.pages_read.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl KeyExchangeSource for TestSource {
    async fn counts(&self) -> Result<KeyExchangeCounts, PlatformWalletError> {
        let mut counts = [0u64; KEY_EXCHANGE_BUCKETS];
        for (bucket, entries) in &self.buckets {
            counts[*bucket as usize] = entries.len() as u64;
        }
        let proved_at_height = {
            let mut height = self.counts_proved_at.lock().unwrap();
            let next = *height + *self.blocks_per_count.lock().unwrap();
            std::mem::replace(&mut *height, next)
        };
        Ok(KeyExchangeCounts {
            counts,
            proved_at_height,
            proved_at_time_ms: APPENDED_AT,
        })
    }

    async fn page(
        &self,
        bucket: u8,
        start_position: u64,
    ) -> Result<KeyExchangePage, PlatformWalletError> {
        if *self.failing_page.lock().unwrap() == Some((bucket, start_position)) {
            return Err(PlatformWalletError::Sdk(dash_sdk::Error::Generic(
                "the node did not answer".to_string(),
            )));
        }
        self.pages_read
            .lock()
            .unwrap()
            .push((bucket, start_position));
        let _in_flight = self.in_flight.ask();
        let on_page = {
            let mut on_page = self.on_page.lock().unwrap();
            match on_page.take() {
                Some((at, run)) if at == (bucket, start_position) => Some(run),
                other => {
                    *on_page = other;
                    None
                }
            }
        };
        if let Some(run) = on_page {
            run();
        }
        let stall = {
            let mut stall = self.stall_page.lock().unwrap();
            if *stall == Some((bucket, start_position)) {
                *stall = None;
                true
            } else {
                false
            }
        };
        if stall {
            self.stall_entered.notify_one();
            std::future::pending::<()>().await;
        }
        self.in_flight.answer(bucket).await;
        let entries = self.buckets.get(&bucket).cloned().unwrap_or_default();
        let total_count = entries.len() as u64;
        let served = self
            .served_below
            .lock()
            .unwrap()
            .get(&bucket)
            .copied()
            .unwrap_or(usize::MAX);
        Ok(KeyExchangePage::new(
            bucket,
            PrivateDocumentEntries {
                entries: entries
                    .into_iter()
                    .take(served)
                    .skip(start_position as usize)
                    .take(self.page_size)
                    .collect(),
                total_count,
                chunk_power: None,
            },
        ))
    }

    async fn identity(&self, id: Identifier) -> Result<ProvedIdentity, PlatformWalletError> {
        if self.failing_identities.contains(&id) || self.too_large.contains(&id) {
            return Err(PlatformWalletError::Sdk(dash_sdk::Error::Generic(
                "the identity was not read whole".to_string(),
            )));
        }
        Ok(ProvedIdentity {
            identity: self.identities.get(&id).cloned(),
            proved_at_height: *self.proved_at_height.lock().unwrap(),
        })
    }

    async fn identity_keys(
        &self,
        id: Identifier,
        key_ids: &BTreeSet<KeyID>,
    ) -> Result<ProvedKeys, PlatformWalletError> {
        if self.failing_identities.contains(&id) {
            return Err(PlatformWalletError::Sdk(dash_sdk::Error::Generic(
                "the node did not answer".to_string(),
            )));
        }
        // Every key asked for is covered: held, or proved absent
        let proved_at_height = *self.proved_at_height.lock().unwrap();
        Ok(match self.identities.get(&id) {
            None => ProvedKeys::absent(id, proved_at_height),
            Some(_) if self.without_named_keys.contains(&id) => {
                ProvedKeys::new(id, key_ids, BTreeMap::new(), proved_at_height)
            }
            Some(identity) => ProvedKeys::new(
                id,
                key_ids,
                identity.public_keys().clone(),
                proved_at_height,
            ),
        })
    }

    async fn signing_cut_off(&self) -> Result<KeyExchangeSigningCutOff, PlatformWalletError> {
        self.cut_off_reads.fetch_add(1, Ordering::SeqCst);
        if *self.failing_cut_off.lock().unwrap() {
            return Err(PlatformWalletError::Sdk(dash_sdk::Error::Generic(
                "the node did not answer".to_string(),
            )));
        }
        Ok(signing_cut_off_of(
            self.ecdsa_p384_switch.lock().unwrap().clone(),
            *self.cut_off_proved_at.lock().unwrap(),
        ))
    }
}

/// A wallet owning `parties`, the first at identity index 0, and the persister it stores to.
pub(crate) async fn wallet_of(
    parties: &[&Party],
) -> (Arc<PlatformWallet>, Arc<RecordingPersister>) {
    struct Events;
    impl EventHandler for Events {}
    impl PlatformEventHandler for Events {}
    let persister = Arc::new(RecordingPersister::new());
    let manager = PlatformWalletManager::new(
        Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_version(dpp::version::PlatformVersion::latest())
                .build()
                .unwrap(),
        ),
        Arc::clone(&persister),
        Arc::new(Events),
    );
    let wallet = manager
        .create_wallet_from_seed_bytes(
            key_wallet::Network::Testnet,
            &WALLET_SEED,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet.wallet_id()).unwrap();
        for (index, party) in parties.iter().enumerate() {
            info.identity_manager
                .add_identity(
                    party.identity(),
                    index as u32,
                    wallet.wallet_id(),
                    &wallet.identity().persister,
                )
                .unwrap();
        }
    }
    (wallet, persister)
}

pub(crate) async fn book_of(wallet: &PlatformWallet, id: &Identifier) -> KeyExchangeBook {
    let info = wallet.identity().core.ledger().read().await.unwrap();
    info.identity_manager
        .managed_identity(id)
        .unwrap()
        .key_exchanges()
        .clone()
}

/// The cursors the wallet persisted for `id`, furthest per bucket.
fn persisted_cursors(persister: &RecordingPersister, id: &Identifier) -> BTreeMap<u8, u64> {
    let mut cursors = BTreeMap::new();
    for (_, changeset) in persister.stored() {
        for cursor in changeset
            .key_exchanges
            .into_iter()
            .flat_map(|cs| cs.cursors)
        {
            if cursor.identity_id == *id {
                let kept = cursors.entry(cursor.bucket).or_insert(0);
                *kept = (*kept).max(cursor.next_position);
            }
        }
    }
    cursors
}

/// A node behind the one that counted serves a bucket's pages empty past what it holds: the
/// sync stops that bucket there, its cursor unchanged past the last entry served, and reports
/// the entries counted and not served for that bucket. Once a node serves them, nothing is
/// reported.
#[tokio::test]
async fn should_report_the_entries_it_counted_and_was_not_served() {
    let alice = Party::new(0xB5, &[(5, 0x45)]);
    let (wallet, persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice]);
    let bucket = key_exchange_bucket(0, alice.column());
    source.append_noise(bucket);
    source.append_noise(bucket);

    source.served_below.lock().unwrap().insert(bucket, 0);
    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.entries_not_served, BTreeMap::from([(bucket, 2)]));
    assert_eq!(report.deferred_entries, 0);
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Blocked);
    assert_eq!(book_of(&wallet, &alice.id).await.next_position(bucket), 0);
    assert_eq!(persisted_cursors(&persister, &alice.id).get(&bucket), None);

    source.served_below.lock().unwrap().insert(bucket, 1);
    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.entries_not_served, BTreeMap::from([(bucket, 1)]));
    assert_eq!(book_of(&wallet, &alice.id).await.next_position(bucket), 1);

    source.served_below.lock().unwrap().clear();
    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert!(report.entries_not_served.is_empty());
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
    assert_eq!(book_of(&wallet, &alice.id).await.next_position(bucket), 2);
}

/// Each identity reads its column and its private row, 31 buckets, the same the SDK names;
/// the wallet reads the union once, and only buckets whose proved count passed a cursor: a
/// second sync with nothing new reads no page.
#[tokio::test]
async fn should_read_the_31_buckets_of_each_identity_only_where_the_counts_moved() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let bob = Party::new(0xB0, &[(5, 0x47)]);
    let (wallet, _persister) = wallet_of(&[&alice, &bob]).await;
    let crypto = TestCrypto::of(&[&alice, &bob]);
    let mut source = TestSource::new(&[&alice, &bob]);
    for bucket in 0..=255u8 {
        source.append_noise(bucket);
    }

    let alice_buckets = identity_buckets(alice.row(), alice.column());
    let bob_buckets = identity_buckets(bob.row(), bob.column());
    assert_eq!(alice_buckets.len(), 31);
    assert_eq!(
        alice_buckets,
        key_exchange_buckets_to_scan(&alice.recovery_secret, &alice.id)
            .into_iter()
            .collect::<BTreeSet<u8>>()
    );
    let union: BTreeSet<u8> = alice_buckets.union(&bob_buckets).copied().collect();

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(
        report.buckets_read,
        union.iter().copied().collect::<Vec<_>>()
    );
    assert_eq!(
        source.pages_read(),
        union.iter().map(|bucket| (*bucket, 0)).collect::<Vec<_>>(),
        "one page per bucket of the union, from the start"
    );
    assert_eq!(report.entries_read, union.len() as u64);
    assert_eq!(report.exchanges_opened, 0, "noise opens nothing");
    for (party, buckets) in [(&alice, &alice_buckets), (&bob, &bob_buckets)] {
        let book = book_of(&wallet, &party.id).await;
        assert_eq!(
            book.cursors().keys().copied().collect::<BTreeSet<u8>>(),
            *buckets,
            "a cursor on each of its own buckets and no other"
        );
        assert!(book.cursors().values().all(|next| *next == 1));
    }

    let again = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert!(again.buckets_read.is_empty());
    assert_eq!(source.pages_read().len(), union.len(), "no page read again");
}

/// A page that cannot be read ends the sync with its error; the cursor stays past the last
/// processed page only, in memory and as persisted, and the next sync reads on from there.
#[tokio::test]
async fn should_not_move_a_cursor_past_a_page_it_did_not_process() {
    let alice = Party::new(0xA1, &[(5, 0x45)]);
    let (wallet, persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice]);
    let bucket = key_exchange_bucket(0, alice.column());
    for _ in 0..5 {
        source.append_noise(bucket);
    }
    source.page_size = 2;
    *source.failing_page.lock().unwrap() = Some((bucket, 2));

    let refused = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect_err("the second page is not read");
    assert!(
        matches!(refused, PlatformWalletError::Sdk(_)),
        "{refused:?}"
    );
    assert_eq!(book_of(&wallet, &alice.id).await.next_position(bucket), 2);
    assert_eq!(
        persisted_cursors(&persister, &alice.id).get(&bucket),
        Some(&2)
    );

    *source.failing_page.lock().unwrap() = None;
    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(book_of(&wallet, &alice.id).await.next_position(bucket), 5);
    assert_eq!(
        persisted_cursors(&persister, &alice.id).get(&bucket),
        Some(&5)
    );
    assert!(source.pages_read().contains(&(bucket, 2)));
    assert!(!source.pages_read().contains(&(bucket, 1)));
}

/// A restored identity reads on from its kept cursors; an identity with none reads from 0,
/// so a bucket both read is paged from the lower cursor and each identity processes only
/// what is past its own.
#[tokio::test]
async fn should_start_a_restored_identity_at_its_cursors_and_a_new_one_at_zero() {
    let alice = Party::new(0xA2, &[(5, 0x45)]);
    let bob = Party::new(0xB2, &[(5, 0x47)]);
    let (wallet, _persister) = wallet_of(&[&alice, &bob]).await;
    let crypto = TestCrypto::of(&[&alice, &bob]);
    let mut source = TestSource::new(&[&alice, &bob]);
    // In Alice's row and Bob's column: both read it.
    let sealed = alice.write_to(&bob, 5, 1);
    let shared = sealed.bucket;
    source.append_exchange(&sealed);
    source.append_noise(shared);
    source.append_noise(shared);
    {
        let mut info = wallet.identity().core.ledger().write().await.unwrap();
        info.identity_manager
            .managed_identity_mut(&alice.id)
            .unwrap()
            .key_exchanges_mut()
            .restore([(shared, 2)].into(), []);
    }

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert!(
        source.pages_read().contains(&(shared, 0)),
        "from the lower cursor"
    );
    assert_eq!(report.exchanges_opened, 1, "Bob's only");
    let alice_book = book_of(&wallet, &alice.id).await;
    let bob_book = book_of(&wallet, &bob.id).await;
    assert!(
        alice_book.exchanges().is_empty(),
        "Alice's kept cursor is past it"
    );
    assert_eq!(
        bob_book
            .exchange(&alice.id, &sealed.exchange_id)
            .map(|kept| kept.position),
        Some(0)
    );
    assert_eq!(alice_book.next_position(shared), 3);
    assert_eq!(bob_book.next_position(shared), 3);
}

/// An exchange written to the second of two keys opens after the first is tried, is kept
/// with that key, and its secret opens again from the kept entry.
#[tokio::test]
async fn should_open_an_exchange_as_recipient_with_the_second_of_two_keys() {
    let alice = Party::new(0xA3, &[(5, 0x45), (6, 0x46)]);
    let xavier = Party::new(0xC3, &[(5, 0x48)]);
    let (wallet, persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 6, 2);
    source.append_exchange(&sealed);

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 1);
    assert_eq!(crypto.decapsulations(), 2, "key 5, then key 6");
    let book = book_of(&wallet, &alice.id).await;
    let kept = book
        .exchange(&xavier.id, &sealed.exchange_id)
        .expect("kept")
        .clone();
    assert_eq!(kept.recipient_id, alice.id);
    assert_eq!(kept.recipient_key_id, 6);
    assert_eq!(kept.initiator_key_id, 1);
    assert_eq!((kept.bucket, kept.position), (sealed.bucket, 0));
    assert_eq!(kept.block_time_ms, APPENDED_AT);
    assert!(persister.stored().iter().any(|(_, changeset)| changeset
        .key_exchanges
        .as_ref()
        .is_some_and(|cs| cs.exchanges.iter().any(|record| record.exchange == kept))));

    let secret = wallet
        .identity()
        .key_exchange_secret(&alice.id, &kept, &crypto)
        .await
        .expect("opened again");
    assert_eq!(*secret, *sealed.shared_secret);
}

/// An exchange the wallet's identity wrote opens with its recovery secret alone, with no
/// decapsulation.
#[tokio::test]
async fn should_open_an_exchange_as_initiator_with_the_recovery_secret() {
    let alice = Party::new(0xA4, &[(5, 0x45)]);
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = alice.write_to(&xavier, 5, 3);
    assert_eq!(sealed.bucket >> 4, alice.row());
    source.append_exchange(&sealed);

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 1);
    assert_eq!(crypto.decapsulations(), 0);
    let kept = book_of(&wallet, &alice.id)
        .await
        .exchange(&alice.id, &sealed.exchange_id)
        .expect("kept")
        .clone();
    assert!(kept.is_initiated_by(&alice.id));
    assert_eq!(kept.counterparty(&alice.id), xavier.id);
    let secret = wallet
        .identity()
        .key_exchange_secret(&alice.id, &kept, &crypto)
        .await
        .expect("opened again");
    assert_eq!(*secret, *sealed.shared_secret);
}

/// An entry that waits for an identity's exchanges waits in vain only while they are kept from being
/// read to where they were counted. One of another identity does not hold it back.
#[test]
fn should_say_whether_waiting_for_an_identitys_exchanges_helps() {
    let synced = |disposition| KeyExchangesSynced {
        report: KeyExchangeSyncReport {
            disposition,
            ..Default::default()
        },
        counted_at: Some(10),
    };
    let blocked = synced(KeyExchangeReadDisposition::Blocked);
    for (read_to, expected) in [
        (None, KeyExchangeReadDisposition::Blocked),
        (Some(9), KeyExchangeReadDisposition::Blocked),
        (Some(10), KeyExchangeReadDisposition::ReadAgain),
    ] {
        assert_eq!(blocked.waits_past(read_to), expected, "{read_to:?}");
        for other in [
            KeyExchangeReadDisposition::Complete,
            KeyExchangeReadDisposition::ReadAgain,
        ] {
            assert_eq!(
                synced(other).waits_past(read_to),
                KeyExchangeReadDisposition::ReadAgain
            );
        }
    }
}

/// An entry whose identities the network proves only at a block before the one that appended
/// it is not judged: nothing is kept, the bucket's cursor stops at that entry, and a later sync,
/// once the proofs are at or past its block, reads it again and keeps the exchange.
#[tokio::test]
async fn should_leave_an_entry_for_later_while_its_identities_are_proved_before_its_block() {
    let alice = Party::new(0xA7, &[(5, 0x45)]);
    let xavier = Party::new(0xC7, &[(5, 0x48)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = alice.write_to(&xavier, 5, 3);
    source.append_exchange(&sealed);
    // The entry is at position 0, appended at height 1,000: prove the identities at 999
    *source.proved_at_height.lock().unwrap() = 999;

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 0);
    assert_eq!(report.deferred_entries, 1);
    assert_eq!(report.disposition, KeyExchangeReadDisposition::ReadAgain);
    assert!(book_of(&wallet, &alice.id)
        .await
        .exchange(&alice.id, &sealed.exchange_id)
        .is_none());

    *source.proved_at_height.lock().unwrap() = 1_000;
    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced again");
    assert_eq!(report.deferred_entries, 0);
    assert_eq!(report.disposition, KeyExchangeReadDisposition::Complete);
    assert_eq!(report.exchanges_opened, 1, "the entry was read again");
    assert!(book_of(&wallet, &alice.id)
        .await
        .exchange(&alice.id, &sealed.exchange_id)
        .is_some());
}

/// The signing cut-off of a proved read of the switches at `height`, in which the
/// `KeyTypeEcdsaP384` switch stands at `status`.
pub(crate) fn signing_cut_off_of(
    status: EmergencySwitchStatus,
    height: u64,
) -> KeyExchangeSigningCutOff {
    let metadata = ResponseMetadata {
        height,
        protocol_version: dpp::version::PlatformVersion::latest().protocol_version,
        ..Default::default()
    };
    let snapshot = EmergencySwitchSnapshot::new(
        Some(EmergencySwitchStatuses(
            [(EmergencySwitch::KeyTypeEcdsaP384, status)].into(),
        )),
        &metadata,
    )
    .expect("a snapshot");
    KeyExchangeSigningCutOff::from_snapshot(&snapshot)
}

/// The status of the `KeyTypeEcdsaP384` switch that three quarters of the evonodes turned off
/// in a block of time `off_since_ms`.
pub(crate) fn ecdsa_p384_off_since(off_since_ms: TimestampMillis) -> EmergencySwitchStatus {
    let off = EmergencySwitchStatus::default()
        .advance(3, 4, off_since_ms, dpp::version::PlatformVersion::latest())
        .expect("advances");
    assert_eq!(off.off_since_ms(), Some(off_since_ms));
    off
}

/// Once the network turns ECDSA P-384 off, an exchange appended from that time on is refused,
/// as final, for the identity that wrote it and for the one it was written to alike: nothing is
/// kept and the cursor moves past it. The cut-off is read once for the sync.
#[tokio::test]
async fn should_pass_over_an_exchange_appended_once_ecdsa_p384_is_off() {
    let alice = Party::new(0xAB, &[(5, 0x45)]);
    let xavier = Party::new(0xCB, &[(5, 0x48)]);
    let (wallet, persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let written = alice.write_to(&xavier, 5, 3);
    let received = xavier.write_to(&alice, 5, 4);
    source.append_exchange(&written);
    source.append_exchange(&received);
    // Off in the block that appended them. The proof is of a block before the entries': off is
    // latched, so it decides them all the same.
    *source.ecdsa_p384_switch.lock().unwrap() = ecdsa_p384_off_since(APPENDED_AT);
    *source.cut_off_proved_at.lock().unwrap() = 999;

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.entries_read, 2);
    assert_eq!(report.exchanges_opened, 0);
    assert_eq!(report.deferred_entries, 0, "refused, not left for later");
    let book = book_of(&wallet, &alice.id).await;
    assert!(book.exchange(&alice.id, &written.exchange_id).is_none());
    assert!(book.exchange(&xavier.id, &received.exchange_id).is_none());
    let cursors = persisted_cursors(&persister, &alice.id);
    for sealed in [&written, &received] {
        assert!(
            cursors.get(&sealed.bucket).is_some_and(|next| *next >= 1),
            "the cursor of bucket {} moved past the entry",
            sealed.bucket
        );
    }
    assert_eq!(source.cut_off_reads.load(Ordering::SeqCst), 1);
}

/// What the cut-off settles is settled before the parties are read: an entry appended once
/// ECDSA P-384 was off is passed over even when the other party's keys cannot be read, where
/// that failed read would otherwise end the sync.
#[tokio::test]
async fn should_pass_over_an_entry_past_the_cut_off_without_reading_its_parties() {
    let alice = Party::new(0xAF, &[(5, 0x45)]);
    let xavier = Party::new(0xCF, &[(5, 0x48)]);
    let (wallet, persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 7);
    source.append_exchange(&sealed);
    source.failing_identities.insert(xavier.id);
    *source.ecdsa_p384_switch.lock().unwrap() = ecdsa_p384_off_since(APPENDED_AT);

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced: the party was not read");
    assert_eq!(report.exchanges_opened, 0);
    assert_eq!(report.deferred_entries, 0);
    assert_eq!(
        persisted_cursors(&persister, &alice.id).get(&sealed.bucket),
        Some(&1),
        "past the entry"
    );
}

/// An exchange appended before the time ECDSA P-384 was turned off stays valid: a wallet that
/// syncs after the switch went off still keeps it.
#[tokio::test]
async fn should_keep_an_exchange_appended_before_ecdsa_p384_was_turned_off() {
    let alice = Party::new(0xAC, &[(5, 0x45)]);
    let xavier = Party::new(0xDC, &[(5, 0x48)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 3);
    source.append_exchange(&sealed);
    *source.ecdsa_p384_switch.lock().unwrap() = ecdsa_p384_off_since(APPENDED_AT + 1);

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 1);
    assert!(book_of(&wallet, &alice.id)
        .await
        .exchange(&xavier.id, &sealed.exchange_id)
        .is_some());
}

/// While the cut-off is proved, with ECDSA P-384 not off, only at a block before the one that
/// appended an entry, the entry is not judged: nothing is kept, the bucket's cursor stops at
/// it, and the cut-off is asked for once more, as a node may serve the block before the latest.
/// A later sync, once the proof is at or past the entry's block, keeps the exchange.
#[tokio::test]
async fn should_leave_an_entry_for_later_while_the_cut_off_is_proved_before_its_block() {
    let alice = Party::new(0xAD, &[(5, 0x45)]);
    let xavier = Party::new(0xCD, &[(5, 0x48)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 3);
    source.append_exchange(&sealed);
    // The entry is at position 0, appended at height 1,000: prove the cut-off at 999
    *source.cut_off_proved_at.lock().unwrap() = 999;

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 0);
    assert_eq!(report.deferred_entries, 1);
    assert_eq!(source.cut_off_reads.load(Ordering::SeqCst), 2);
    assert!(book_of(&wallet, &alice.id)
        .await
        .exchange(&xavier.id, &sealed.exchange_id)
        .is_none());

    *source.cut_off_proved_at.lock().unwrap() = 1_000;
    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced again");
    assert_eq!(report.deferred_entries, 0);
    assert_eq!(report.exchanges_opened, 1, "the entry was read again");
    assert!(book_of(&wallet, &alice.id)
        .await
        .exchange(&xavier.id, &sealed.exchange_id)
        .is_some());
}

/// A read of the cut-off that fails never passes an entry over: the sync fails and no cursor
/// moves, so the next sync reads the entry again and keeps it.
#[tokio::test]
async fn should_not_pass_over_an_entry_when_the_cut_off_read_failed() {
    let alice = Party::new(0xAE, &[(5, 0x45)]);
    let xavier = Party::new(0xCE, &[(5, 0x48)]);
    let (wallet, persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 7);
    source.append_exchange(&sealed);
    *source.failing_cut_off.lock().unwrap() = true;

    let failed = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await;
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(
        persisted_cursors(&persister, &alice.id).get(&sealed.bucket),
        None,
        "no cursor moved"
    );

    *source.failing_cut_off.lock().unwrap() = false;
    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced once the read succeeds");
    assert_eq!(report.exchanges_opened, 1, "read again, and kept");
}

/// An exchange's id is derived from its secret, so a copy of a kept entry, appended again in
/// the same bucket, is the same exchange: kept once, at its first position, in the same sync
/// and in a later one, and nothing is refused.
#[tokio::test]
async fn should_keep_an_exchange_once_when_its_entry_is_appended_again() {
    let alice = Party::new(0xA5, &[(5, 0x45)]);
    let xavier = Party::new(0xC5, &[(5, 0x48)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 4);
    source.append_exchange(&sealed);
    source.append_exchange(&sealed);

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 1);
    assert_eq!(report.entries_read, 2);

    source.append_exchange(&sealed);
    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced again");
    assert_eq!(report.exchanges_opened, 0);

    let book = book_of(&wallet, &alice.id).await;
    let kept = book
        .exchange(&xavier.id, &sealed.exchange_id)
        .expect("kept");
    assert_eq!(kept.position, 0);
    let secret = wallet
        .identity()
        .key_exchange_secret(&alice.id, kept, &crypto)
        .await
        .expect("opens");
    assert_eq!(*secret, *sealed.shared_secret);
    assert_eq!(book.exchanges().len(), 1);
    assert_eq!(book.next_position(sealed.bucket), 3);
}

/// A key the seed does not derive (one the identity registered from another source) is a
/// key the wallet does not hold, not a bad entry: its decapsulation is refused before it
/// runs, the entry written to it is passed over, and the identity's other key still opens
/// the entry written to that one.
#[tokio::test]
async fn should_pass_over_a_key_the_seed_does_not_derive() {
    let alice = Party::new(0xA6, &[(5, 0x45), (6, 0x46)]);
    let xavier = Party::new(0xC6, &[(5, 0x48)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]).seed_derives(0, 5, [0x49; 112]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let to_key_5 = xavier.write_to(&alice, 5, 5);
    let to_key_6 = xavier.write_to(&alice, 6, 6);
    source.append_exchange(&to_key_5);
    source.append_exchange(&to_key_6);

    let key_5 = alice.identity().public_keys()[&5].clone();
    let kem_ciphertext = *key_exchange_entry_parts(&to_key_5.entry)
        .expect("an entry")
        .kem_ciphertext;
    assert!(matches!(
        crypto
            .key_exchange_decapsulate(0, &key_5, &kem_ciphertext)
            .await
            .expect("answered"),
        KeyExchangeDecapsulation::KeyNotHeld
    ));

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 1);
    let book = book_of(&wallet, &alice.id).await;
    assert!(book.exchange(&xavier.id, &to_key_5.exchange_id).is_none());
    assert_eq!(
        book.exchange(&xavier.id, &to_key_6.exchange_id)
            .map(|kept| kept.recipient_key_id),
        Some(6)
    );
    assert_eq!(book.next_position(to_key_5.bucket), 2);
}

/// A provider that resolves another wallet's seed answers `KeyNotHeld` for every key, so
/// every entry written to the wallet's identities would be passed over and the cursors moved
/// past it for good: the sync refuses it as `SeedMismatch` before it derives a row or reads a
/// bucket, and no cursor moves. The wallet's own provider then opens the exchange.
#[tokio::test]
async fn should_refuse_a_provider_of_another_wallet_before_any_cursor_moves() {
    let alice = Party::new(0xA9, &[(5, 0x45)]);
    let xavier = Party::new(0xC9, &[(5, 0x48)]);
    let (wallet, persister) = wallet_of(&[&alice]).await;
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 9);
    source.append_exchange(&sealed);
    let crypto = TestCrypto::of(&[&alice]).of_another_wallet();

    let refused = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect_err("another wallet's provider is refused");
    assert!(
        matches!(refused, PlatformWalletError::SeedMismatch { .. }),
        "{refused:?}"
    );
    assert_eq!(crypto.decapsulations(), 0);
    assert!(source.pages_read().is_empty());
    let book = book_of(&wallet, &alice.id).await;
    assert!(book.cursors().is_empty());
    assert!(book.exchanges().is_empty());
    assert!(persisted_cursors(&persister, &alice.id).is_empty());

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &TestCrypto::of(&[&alice]))
        .await
        .expect("synced with the wallet's own provider");
    assert_eq!(report.exchanges_opened, 1);
    assert!(book_of(&wallet, &alice.id)
        .await
        .exchange(&xavier.id, &sealed.exchange_id)
        .is_some());
}

/// A page the persister did not take moves nothing: the sync ends with the store's error, no
/// cursor moves and no exchange is kept, so a restart cannot find a cursor ahead of exchanges
/// it never kept. The next sync reads the page again and keeps it.
#[tokio::test]
async fn should_move_no_cursor_for_a_page_the_persister_did_not_take() {
    let alice = Party::new(0xB6, &[(5, 0x45)]);
    let xavier = Party::new(0xC6, &[(5, 0x48)]);
    let (wallet, persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 14);
    source.append_exchange(&sealed);

    persister.fail_next_store(PersistenceErrorKind::Fatal);
    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect_err("the page was not stored");
    let book = book_of(&wallet, &alice.id).await;
    assert!(book.exchanges().is_empty());
    assert_eq!(book.next_position(sealed.bucket), 0);
    let committed_exchanges = |persister: &RecordingPersister| {
        persister
            .committed(&wallet.wallet_id())
            .into_iter()
            .filter_map(|changeset| changeset.key_exchanges)
            .flat_map(|cs| cs.exchanges)
            .count()
    };
    assert_eq!(committed_exchanges(&persister), 0);

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 1);
    assert_eq!(
        book_of(&wallet, &alice.id)
            .await
            .next_position(sealed.bucket),
        1
    );
    assert_eq!(committed_exchanges(&persister), 1);
}

/// A page that names an identity the wallet no longer holds (removed while the page was read)
/// is kept for the identities it still holds: the removed one's cursor and exchanges are not
/// stored, so the store's check of the wallet's identities does not refuse the whole page.
#[tokio::test]
async fn should_keep_a_page_only_for_the_identities_the_wallet_still_holds() {
    let alice = Party::new(0xB7, &[(5, 0x45)]);
    let bob = Party::new(0xB8, &[(5, 0x46)]);
    let (wallet, persister) = wallet_of(&[&alice, &bob]).await;
    {
        let identity = wallet.identity();
        let mut info = identity.core.ledger().write().await.unwrap();
        info.identity_manager
            .remove_identity(&bob.id, &identity.persister)
            .expect("removed");
    }
    let cursor = |identity_id| KeyExchangeCursorEntry {
        identity_id,
        bucket: 9,
        next_position: 4,
    };
    wallet
        .identity()
        .keep_key_exchange_page(
            KeyExchangeChangeSet {
                cursors: vec![cursor(alice.id), cursor(bob.id)],
                ..Default::default()
            },
            &[],
            &[],
        )
        .await
        .expect("kept");
    assert_eq!(book_of(&wallet, &alice.id).await.next_position(9), 4);
    assert_eq!(persisted_cursors(&persister, &alice.id).get(&9), Some(&4));
    assert!(persisted_cursors(&persister, &bob.id).is_empty());
}

/// A host that locks the wallet while the store answers a read gets no key kept from that
/// read: the exchange is left for later as when the store is locked, and the next use asks the
/// store again.
#[tokio::test]
async fn should_keep_no_wrapping_key_the_store_gave_while_the_host_locked_the_wallet() {
    let alice = Party::new(0xB9, &[(5, 0x45)]);
    let xavier = Party::new(0xC9, &[(5, 0x48)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    crypto.store().key = Some([0x21; 32]);
    let locking = Arc::clone(&wallet);
    crypto.store().on_read = Some(Box::new(move || {
        locking.identity().forget_key_exchange_wrapping_key()
    }));
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 15);
    source.append_exchange(&sealed);

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 0);
    assert!(report.wrapping_key_unavailable);
    assert_eq!(
        book_of(&wallet, &alice.id)
            .await
            .next_position(sealed.bucket),
        0
    );
    assert!(wallet
        .identity()
        .core
        .generation()
        .key_exchange_wrapping_key()
        .is_none());

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 1);
    assert_eq!(crypto.store().reads, 2);
}

/// Two first uses at once ask the store one after the other: the second finds the key the
/// first made, so the store keeps one key and every wrap is under it.
#[tokio::test]
async fn should_make_one_wrapping_key_for_two_first_uses_at_once() {
    let alice = Party::new(0xBA, &[(5, 0x45)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let identity = wallet.identity();
    let (first, second) = tokio::join!(
        identity.key_exchange_wrapping_key_from(&crypto),
        identity.key_exchange_wrapping_key_from(&crypto)
    );
    let (first, second) = (
        first.expect("answered").expect("a key"),
        second.expect("answered").expect("a key"),
    );
    assert_eq!(*first, *second);
    let store = crypto.store();
    assert_eq!(
        store.reads, 1,
        "the second use waited for the first, then held its key"
    );
    assert_eq!(store.writes, 1);
    assert_eq!(store.key, Some(*first));
}

/// A store that fails to keep a new key, unlocked, is not a locked device: the sync ends with
/// the store's error, and the entry it could not keep stays ahead of the cursor.
#[tokio::test]
async fn should_end_the_sync_with_the_stores_failure_to_keep_a_new_key() {
    let alice = Party::new(0xBB, &[(5, 0x45)]);
    let xavier = Party::new(0xCB, &[(5, 0x48)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    crypto.store().fails_new_keys = true;
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 16);
    source.append_exchange(&sealed);

    let refused = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect_err("the store failed");
    assert!(
        matches!(refused, PlatformWalletError::KeyDerivation(_)),
        "{refused:?}"
    );
    assert_eq!(
        book_of(&wallet, &alice.id)
            .await
            .next_position(sealed.bucket),
        0
    );
}

/// Recovering a lost copy is never failed on what the wallet does not know yet: a node behind
/// the exchange's block answers "read again later", and a key the wallet's cached identity
/// lacks is read from the identity as proved, which opens the exchange.
#[tokio::test]
async fn should_read_a_lost_copy_again_later_rather_than_fail_it() {
    let alice = Party::new(0xAA, &[(5, 0x45), (6, 0x46)]);
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 6, 17);
    source.append_exchange(&sealed);
    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    let kept = book_of(&wallet, &alice.id)
        .await
        .exchange(&xavier.id, &sealed.exchange_id)
        .cloned()
        .expect("kept");

    // A replaced wrapping key, and a wallet whose cached identity lacks key 6
    crypto.store().key = Some([0x77; 32]);
    wallet.identity().forget_key_exchange_wrapping_key();
    {
        let identity = wallet.identity();
        let mut info = identity.core.ledger().write().await.unwrap();
        info.identity_manager
            .wallet_identity_mut(&identity.core.wallet_id, &alice.id)
            .expect("held")
            .identity
            .public_keys_mut()
            .remove(&6);
    }

    source.served_below.lock().unwrap().insert(sealed.bucket, 0);
    let later = wallet
        .identity()
        .key_exchange_secret_from(&source, &alice.id, &kept, &crypto)
        .await
        .expect_err("the node is behind");
    assert!(
        matches!(
            later,
            PlatformWalletError::KeyExchangeSecretNotYetReopened {
                owner_id,
                bucket,
                position,
                proved_at_height: None,
                ..
            } if owner_id == alice.id && bucket == kept.bucket && position == kept.position
        ),
        "{later:?}"
    );
    assert!(later.is_retryable());
    assert!(later
        .to_string()
        .contains("the node serving its entry is behind"));

    // The page served, but the identity proved only below the exchange's block
    source.served_below.lock().unwrap().clear();
    *source.proved_at_height.lock().unwrap() = kept.block_height - 1;
    let later = wallet
        .identity()
        .key_exchange_secret_from(&source, &alice.id, &kept, &crypto)
        .await
        .expect_err("the identity is proved below the exchange's block");
    assert!(
        matches!(
            later,
            PlatformWalletError::KeyExchangeSecretNotYetReopened {
                proved_at_height: Some(height),
                ..
            } if height == kept.block_height - 1
        ),
        "{later:?}"
    );
    assert!(later
        .to_string()
        .contains(&format!("proved only at height {}", kept.block_height - 1)));
    *source.proved_at_height.lock().unwrap() = 1_000_000;

    source.served_below.lock().unwrap().clear();
    let secret = wallet
        .identity()
        .key_exchange_secret_from(&source, &alice.id, &kept, &crypto)
        .await
        .expect("reopened with the key as proved");
    assert_eq!(*secret, *sealed.shared_secret);
}

/// The exchange to reuse with a counterparty is the newest whose recipient key still takes
/// new exchanges.
#[tokio::test]
async fn should_find_the_newest_exchange_whose_recipient_key_is_still_eligible() {
    let alice = Party::new(0xA7, &[(5, 0x45)]);
    let xavier = Party::new(0xC7, &[(5, 0x48), (6, 0x4A)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let older = alice.write_to(&xavier, 5, 7);
    let newer = alice.write_to(&xavier, 6, 8);
    source.append_exchange(&older);
    source.append_exchange(&newer);
    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");

    let after = APPENDED_AT + 1;
    let found = |counterparty: Identity| {
        let wallet = Arc::clone(&wallet);
        let alice_id = alice.id;
        async move {
            wallet
                .identity()
                .find_key_exchange(&alice_id, &counterparty, after)
                .await
                .expect("answered")
                .map(|exchange| exchange.exchange_id)
        }
    };
    assert_eq!(found(xavier.identity()).await, Some(newer.exchange_id));
    assert_eq!(
        found(xavier.identity_with_disabled(&[6])).await,
        Some(older.exchange_id)
    );
    assert_eq!(found(xavier.identity_with_disabled(&[5, 6])).await, None);
    let stranger = Party::new(0xD7, &[(5, 0x4B)]);
    assert_eq!(found(stranger.identity()).await, None);
}

/// A host lists what an identity keeps: every exchange of its book, newest first, and nothing
/// for an identity the wallet does not hold.
#[tokio::test]
async fn should_list_the_exchanges_an_identity_keeps_newest_first() {
    let alice = Party::new(0xA7, &[(5, 0x45)]);
    let xavier = Party::new(0xC7, &[(5, 0x48), (6, 0x4A)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    assert!(wallet
        .identity()
        .kept_key_exchanges(&alice.id)
        .await
        .expect("held")
        .is_empty());
    let older = alice.write_to(&xavier, 5, 7);
    let newer = alice.write_to(&xavier, 6, 8);
    source.append_exchange(&older);
    source.append_exchange(&newer);
    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");

    let kept = wallet
        .identity()
        .kept_key_exchanges(&alice.id)
        .await
        .expect("held");
    // The entry appended last is the newest.
    let ids: Vec<[u8; 32]> = kept.iter().map(|exchange| exchange.exchange_id).collect();
    assert_eq!(ids, vec![newer.exchange_id, older.exchange_id]);
    assert!(kept
        .iter()
        .all(|exchange| exchange.counterparty(&alice.id) == xavier.id));

    assert!(matches!(
        wallet.identity().kept_key_exchanges(&xavier.id).await,
        Err(PlatformWalletError::IdentityNotFound(id)) if id == xavier.id
    ));
}

/// Neither a kept exchange nor a sent one prints its id, which links every use of the exchange.
#[test]
fn should_not_print_an_exchange_id() {
    let exchange_id = [0xA7; 32];
    let stored = StoredKeyExchange {
        exchange_id,
        initiator_id: Identifier::new([1; 32]),
        recipient_id: Identifier::new([2; 32]),
        initiator_key_id: 2,
        recipient_key_id: 3,
        bucket: 108,
        position: 0,
        block_height: 500,
        block_time_ms: APPENDED_AT,
        wrapped_secret: WrappedKeyExchangeSecret::from_bytes([0x5C; 61]),
    };
    let sent = KeyExchangeSent {
        exchange_id,
        bucket: 108,
        initiator_key_id: 2,
        recipient_key_id: 3,
    };
    // Each formatter prints exactly these fields, so no other can show up
    assert_eq!(
        format!("{stored:?}"),
        format!(
            "StoredKeyExchange {{ initiator_id: {:?}, recipient_id: {:?}, initiator_key_id: 2, \
             recipient_key_id: 3, bucket: 108, position: 0, block_height: 500, \
             block_time_ms: {APPENDED_AT}, .. }}",
            stored.initiator_id, stored.recipient_id
        )
    );
    assert_eq!(
        format!("{sent:?}"),
        "KeyExchangeSent { bucket: 108, initiator_key_id: 2, recipient_key_id: 3, .. }"
    );
    // The book keys its exchanges by id: it prints the exchanges, never the keys
    let mut book = KeyExchangeBook::default();
    book.advance(108, 1);
    book.record(stored.clone());
    assert_eq!(
        format!("{book:?}"),
        format!(
            "KeyExchangeBook {{ cursors: {{108: 1}}, exchanges: [{stored:?}], \
             exchanges_read_to: None, tag_keys: 0, document_cursors: {{}}, \
             private_contact_requests_v2: [], .. }}"
        )
    );
    // Nor does a writer, a tag key or a request read under the exchange, nor print the tag key
    let writer = ExchangeWriter {
        initiator_id: Identifier::new([1; 32]),
        exchange_id,
        contract_id: Identifier::new([3; 32]),
        document_type_name: "privateContactRequestV2".to_string(),
        writer_id: Identifier::new([2; 32]),
    };
    let tag_key = KeyExchangeTagKeyEntry {
        owner_id: Identifier::new([2; 32]),
        writer: writer.clone(),
        tag_key: [0xB9; 32],
    };
    let request = StoredPrivateContactRequestV2 {
        bucket: 108,
        position: 4,
        initiator_id: Identifier::new([1; 32]),
        exchange_id,
        writer_id: Identifier::new([2; 32]),
        counter: 0,
        block_height: 600,
        block_time_ms: APPENDED_AT,
        contents: PrivateContactRequestV2Contents::Rejected("not a request".to_string()),
        entry_hash: [0xE1; 32],
        entry_salt: [0xA7; 16],
        payload_hash: [0xB9; 32],
    };
    book.keep_tag_key(writer.clone(), tag_key.tag_key);
    book.record_private_contact_request_v2(request.clone());
    for printed in [
        format!("{writer:?}"),
        format!("{tag_key:?}"),
        format!("{request:?}"),
        format!("{book:?}"),
    ] {
        assert!(!printed.contains("167"), "{printed}");
        assert!(!printed.contains("185"), "{printed}");
    }
    // A rewrap, and a changeset holding one, print neither the id nor the wrap
    let rewrap = KeyExchangeRewrap {
        owner_id: Identifier::new([2; 32]),
        initiator_id: Identifier::new([1; 32]),
        exchange_id,
        wrapped_secret: WrappedKeyExchangeSecret::from_bytes([0x5C; 61]),
    };
    assert_eq!(
        format!("{rewrap:?}"),
        format!(
            "KeyExchangeRewrap {{ owner_id: {:?}, initiator_id: {:?}, .. }}",
            rewrap.owner_id, rewrap.initiator_id
        )
    );
    let changeset = format!(
        "{:?}",
        PlatformWalletChangeSet {
            key_exchanges: Some(KeyExchangeChangeSet {
                rewrapped: vec![rewrap],
                ..Default::default()
            }),
            ..Default::default()
        }
    );
    assert!(!changeset.contains("167"), "{changeset}");
    assert!(!changeset.contains("0xa7"), "{changeset}");
}

/// A kept exchange whose wrapped secret does not open, and whose entry, read again where it
/// was kept, does not reopen to it, is reported as not reopened, named by where its entry is
/// and never by its id, and kept as it is.
#[tokio::test]
async fn should_report_an_exchange_whose_entry_does_not_reopen_and_keep_it() {
    let alice = Party::new(0xAB, &[(5, 0x45)]);
    let (wallet, persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice]);
    for _ in 0..5 {
        source.append_noise(108);
    }
    let exchange_id = [0xA7; 32];
    let stored = StoredKeyExchange {
        exchange_id,
        initiator_id: alice.id,
        recipient_id: Identifier::new([2; 32]),
        initiator_key_id: 1,
        recipient_key_id: 3,
        bucket: 108,
        position: 4,
        block_height: 500,
        block_time_ms: APPENDED_AT,
        wrapped_secret: WrappedKeyExchangeSecret::from_bytes([0x5C; 61]),
    };
    {
        let identity = wallet.identity();
        let mut info = identity.core.ledger().write().await.unwrap();
        info.identity_manager
            .wallet_identity_mut(&identity.core.wallet_id, &alice.id)
            .expect("held")
            .key_exchanges_mut()
            .record(stored.clone());
    }
    let refused = wallet
        .identity()
        .key_exchange_secret_from(&source, &alice.id, &stored, &crypto)
        .await
        .expect_err("noise does not reopen");
    assert!(
        matches!(
            refused,
            PlatformWalletError::KeyExchangeSecretNotReopened { owner_id, bucket: 108, position: 4 }
                if owner_id == alice.id
        ),
        "{refused:?}"
    );
    let message = refused.to_string();
    assert!(message.contains("position 4 of bucket 108"), "{message}");
    assert!(!message.contains(&hex::encode(exchange_id)), "{message}");
    assert!(!message.contains(&format!("{exchange_id:?}")), "{message}");
    assert_eq!(source.pages_read(), vec![(108, 4)]);
    assert!(persisted_rewraps(&persister).is_empty());
}

/// The rewraps persisted, in order.
fn persisted_rewraps(persister: &RecordingPersister) -> Vec<KeyExchangeRewrap> {
    persister
        .stored()
        .into_iter()
        .flat_map(|(_, changeset)| changeset.key_exchanges.into_iter())
        .flat_map(|cs| cs.rewrapped)
        .collect()
}

/// The records persisted, in order.
fn persisted_records(persister: &RecordingPersister) -> Vec<KeyExchangeRecord> {
    persister
        .stored()
        .into_iter()
        .flat_map(|(_, changeset)| changeset.key_exchanges.into_iter())
        .flat_map(|cs| cs.exchanges)
        .collect()
}

/// A kept exchange holds its secret wrapped under a key the wallet made from the operating
/// system's random number generator and had the host's store keep, never in the clear: the
/// record persisted holds the same wrap, and the secret opens from it. The store is read once
/// per session, and a session after the host locked the wallet reads the same key again.
#[tokio::test]
async fn should_keep_an_exchanges_secret_wrapped_under_the_stores_key() {
    let alice = Party::new(0xB0, &[(5, 0x45)]);
    let xavier = Party::new(0xC0, &[(5, 0x48)]);
    let (wallet, persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 10);
    source.append_exchange(&sealed);

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 1);
    assert!(!report.wrapping_key_unavailable);
    let wrapping_key = {
        let store = crypto.store();
        assert_eq!((store.reads, store.writes), (1, 1));
        store.key.expect("the store keeps the new key")
    };
    assert_ne!(wrapping_key, [0; 32]);

    let book = book_of(&wallet, &alice.id).await;
    let kept = book
        .exchange(&xavier.id, &sealed.exchange_id)
        .expect("kept");
    let bytes = kept.wrapped_secret.as_bytes();
    assert!(!bytes
        .windows(32)
        .any(|window| window == sealed.shared_secret.as_slice()));
    assert_eq!(
        persisted_records(&persister)
            .iter()
            .map(|record| &record.exchange)
            .collect::<Vec<_>>(),
        vec![kept]
    );
    let secret = wallet
        .identity()
        .key_exchange_secret(&alice.id, kept, &crypto)
        .await
        .expect("opens");
    assert_eq!(*secret, *sealed.shared_secret);
    assert_eq!(crypto.store().reads, 1, "the session holds the key");

    wallet.identity().forget_key_exchange_wrapping_key();
    let secret = wallet
        .identity()
        .key_exchange_secret(&alice.id, kept, &crypto)
        .await
        .expect("opens again");
    assert_eq!(*secret, *sealed.shared_secret);
    let store = crypto.store();
    assert_eq!((store.reads, store.writes), (2, 1));
}

/// While the host's secure store cannot be read (a locked device), an exchange is never kept
/// unwrapped: the sync leaves its entry for later, the cursor stops there, and a use of a kept
/// secret is refused as the wallet being locked. Unlocked, the next sync keeps it.
#[tokio::test]
async fn should_leave_an_exchange_for_later_while_the_store_is_locked() {
    let alice = Party::new(0xB1, &[(5, 0x45)]);
    let xavier = Party::new(0xC1, &[(5, 0x48)]);
    let (wallet, persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    crypto.store().locked = true;
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 11);
    source.append_noise(sealed.bucket);
    source.append_exchange(&sealed);

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 0);
    assert_eq!(report.deferred_entries, 1);
    assert!(report.wrapping_key_unavailable);
    let book = book_of(&wallet, &alice.id).await;
    assert!(book.exchanges().is_empty());
    assert_eq!(book.next_position(sealed.bucket), 1);
    assert!(persisted_records(&persister).is_empty());

    let held = StoredKeyExchange {
        exchange_id: sealed.exchange_id,
        initiator_id: xavier.id,
        recipient_id: alice.id,
        initiator_key_id: 1,
        recipient_key_id: 5,
        bucket: sealed.bucket,
        position: 1,
        block_height: 1,
        block_time_ms: APPENDED_AT,
        wrapped_secret: WrappedKeyExchangeSecret::from_bytes([0x5C; 61]),
    };
    // An exchange the book did not keep is not answered for, before the store is asked
    let reads = crypto.store().reads;
    let refused = wallet
        .identity()
        .key_exchange_secret_from(&source, &alice.id, &held, &crypto)
        .await
        .expect_err("not kept");
    assert!(
        matches!(refused, PlatformWalletError::KeyExchangeNotKept { owner_id, .. } if owner_id == alice.id),
        "{refused:?}"
    );
    assert_eq!(crypto.store().reads, reads);

    crypto.store().locked = false;
    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced unlocked");
    assert_eq!(report.exchanges_opened, 1);
    let kept = book_of(&wallet, &alice.id)
        .await
        .exchange(&xavier.id, &sealed.exchange_id)
        .cloned()
        .expect("kept");

    // A kept exchange's secret is refused as locked while the store is locked
    wallet.identity().forget_key_exchange_wrapping_key();
    crypto.store().locked = true;
    let refused = wallet
        .identity()
        .key_exchange_secret_from(&source, &alice.id, &kept, &crypto)
        .await
        .expect_err("locked");
    assert!(
        matches!(refused, PlatformWalletError::WalletLocked),
        "{refused:?}"
    );
}

/// A new wrapping key the store did not keep wraps nothing: the sync leaves the exchange for
/// later as when the store is locked, and the next sync makes another key.
#[tokio::test]
async fn should_wrap_nothing_with_a_key_the_store_did_not_keep() {
    let alice = Party::new(0xB2, &[(5, 0x45)]);
    let xavier = Party::new(0xC2, &[(5, 0x48)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    crypto.store().refuses_new_keys = true;
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 12);
    source.append_exchange(&sealed);

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 0);
    assert!(report.wrapping_key_unavailable);
    assert!(book_of(&wallet, &alice.id).await.exchanges().is_empty());
    assert_eq!(
        book_of(&wallet, &alice.id)
            .await
            .next_position(sealed.bucket),
        0
    );
    assert!(crypto.store().key.is_none());

    crypto.store().refuses_new_keys = false;
    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 1);
    assert_eq!(crypto.store().writes, 2);
}

/// When the host's wrapping key was replaced, a kept secret no longer opens: the wallet reads
/// the exchange's one entry again where it was kept, opens it with the seed, checks it is the
/// exchange, and wraps it again under the new key, in the book and persisted. No cursor moves.
#[tokio::test]
async fn should_open_a_secret_again_from_its_entry_once_the_wrapping_key_was_replaced() {
    let alice = Party::new(0xB3, &[(5, 0x45)]);
    let xavier = Party::new(0xC3, &[(5, 0x48)]);
    let (wallet, persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 13);
    source.append_noise(sealed.bucket);
    source.append_exchange(&sealed);
    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    let kept = book_of(&wallet, &alice.id)
        .await
        .exchange(&xavier.id, &sealed.exchange_id)
        .cloned()
        .expect("kept");
    let cursors = book_of(&wallet, &alice.id).await.cursors().clone();

    // A restore of the host's store under another key, and a new session
    crypto.store().key = Some([0x77; 32]);
    wallet.identity().forget_key_exchange_wrapping_key();
    let pages_before = source.pages_read().len();
    let secret = wallet
        .identity()
        .key_exchange_secret_from(&source, &alice.id, &kept, &crypto)
        .await
        .expect("opened again from its entry");
    assert_eq!(*secret, *sealed.shared_secret);
    assert_eq!(
        source.pages_read()[pages_before..],
        [(sealed.bucket, kept.position)]
    );

    let rewrapped = book_of(&wallet, &alice.id)
        .await
        .exchange(&xavier.id, &sealed.exchange_id)
        .cloned()
        .expect("still kept");
    assert_ne!(rewrapped.wrapped_secret, kept.wrapped_secret);
    assert_eq!(
        persisted_rewraps(&persister),
        vec![KeyExchangeRewrap {
            owner_id: alice.id,
            initiator_id: xavier.id,
            exchange_id: sealed.exchange_id,
            wrapped_secret: rewrapped.wrapped_secret.clone(),
        }]
    );
    assert_eq!(book_of(&wallet, &alice.id).await.cursors(), &cursors);
    // The rewrap opens under the new key without reading again, and so does the copy read
    // before it: the exchange is opened as the book keeps it now
    for copy in [&rewrapped, &kept] {
        let secret = wallet
            .identity()
            .key_exchange_secret_from(&source, &alice.id, copy, &crypto)
            .await
            .expect("opens");
        assert_eq!(*secret, *sealed.shared_secret);
    }
    assert_eq!(source.pages_read().len(), pages_before + 1);
}

/// An entry's parties are read for the keys it names only: a party too large to read whole
/// is checked like any other, and its exchange kept.
#[tokio::test]
async fn should_keep_an_exchange_from_a_party_too_large_to_read_whole() {
    let alice = Party::new(0xA8, &[(5, 0x45)]);
    let xavier = Party::new(0xC8, &[(5, 0x48)]);
    let (wallet, persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 4);
    source.append_exchange(&sealed);
    source.too_large.insert(xavier.id);

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 1);
    assert!(book_of(&wallet, &alice.id)
        .await
        .exchange(&xavier.id, &sealed.exchange_id)
        .is_some());
    assert_eq!(
        persisted_cursors(&persister, &alice.id).get(&sealed.bucket),
        Some(&1)
    );
}

/// A party proved not to hold the key an entry names refuses that entry, as final: in a
/// bucket holding it and an exchange from a party read as usual, the first is passed over,
/// the second kept, and the cursor moves past both.
#[tokio::test]
async fn should_pass_over_an_entry_whose_named_key_is_proved_absent() {
    let alice = Party::new(0xA9, &[(5, 0x45)]);
    let xavier = Party::new(0xC9, &[(5, 0x48)]);
    // A second writer in xavier's row, so both exchanges land in one bucket
    let yolanda = (0u8..=255)
        .filter(|byte| ![0xA9, 0xC9].contains(byte))
        .map(|byte| Party::new(byte, &[(5, 0x49)]))
        .find(|party| party.row() == xavier.row())
        .expect("a party in the same row");
    let (wallet, persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier, &yolanda]);
    let from_xavier = xavier.write_to(&alice, 5, 4);
    let from_yolanda = yolanda.write_to(&alice, 5, 5);
    assert_eq!(from_xavier.bucket, from_yolanda.bucket);
    source.append_exchange(&from_xavier);
    source.append_exchange(&from_yolanda);
    source.without_named_keys.insert(xavier.id);

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.entries_read, 2);
    assert_eq!(report.exchanges_opened, 1);
    assert_eq!(report.deferred_entries, 0);
    let book = book_of(&wallet, &alice.id).await;
    assert!(book
        .exchange(&xavier.id, &from_xavier.exchange_id)
        .is_none());
    assert!(book
        .exchange(&yolanda.id, &from_yolanda.exchange_id)
        .is_some());
    assert_eq!(
        persisted_cursors(&persister, &alice.id).get(&from_xavier.bucket),
        Some(&2),
        "past both entries"
    );
}

/// A party whose read fails is never passed over: the sync fails and no cursor moves, so the
/// next sync reads the entry again and keeps it.
#[tokio::test]
async fn should_not_pass_over_an_entry_whose_party_read_failed() {
    let alice = Party::new(0xAA, &[(5, 0x45)]);
    let xavier = Party::new(0xCA, &[(5, 0x48)]);
    let (wallet, persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 7);
    source.append_exchange(&sealed);
    source.failing_identities.insert(xavier.id);

    let failed = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await;
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(
        persisted_cursors(&persister, &alice.id).get(&sealed.bucket),
        None,
        "no cursor moved"
    );

    source.failing_identities.clear();
    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced once the read succeeds");
    assert_eq!(report.exchanges_opened, 1, "read again, and kept");
}

/// An identity removed and loaded again while a page was read for it is not the book the page
/// was read for: its new book has not read what came before the page. Nothing of the page is
/// kept for it, its cursor stays where its new book is, nothing is persisted for it, and the
/// next sync reads its buckets from there.
#[tokio::test]
async fn should_keep_nothing_of_a_page_for_an_identity_loaded_again_while_it_was_read() {
    let alice = Party::new(0xB9, &[(5, 0x45)]);
    let (wallet, persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice]);
    let bucket = key_exchange_bucket(0, alice.column());
    source.append_noise(bucket);
    source.append_noise(bucket);
    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(book_of(&wallet, &alice.id).await.next_position(bucket), 2);

    source.append_noise(bucket);
    source.append_noise(bucket);
    let reload = {
        let wallet = Arc::clone(&wallet);
        let identity = alice.identity();
        Box::new(move || {
            let handle = wallet.identity();
            let mut info = handle
                .core
                .ledger()
                .try_write()
                .expect("not held while a page is read")
                .unwrap();
            info.identity_manager
                .remove_identity(&identity.id(), &handle.persister)
                .expect("removed");
            info.identity_manager
                .add_identity(identity, 0, wallet.wallet_id(), &handle.persister)
                .expect("loaded again");
        }) as Box<dyn FnOnce() + Send>
    };
    *source.on_page.lock().unwrap() = Some(((bucket, 2), reload));
    let persisted = persisted_cursors(&persister, &alice.id);
    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.identities_replaced, vec![alice.id]);
    assert_eq!(
        book_of(&wallet, &alice.id).await.next_position(bucket),
        0,
        "the new book is not moved past what it has not read"
    );
    assert_eq!(persisted_cursors(&persister, &alice.id), persisted);

    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(book_of(&wallet, &alice.id).await.next_position(bucket), 4);
}

/// A wallet removed while a lost copy's entry was read again is not handed the secret: the
/// recovery ends with the wallet's removal, not with success.
#[tokio::test]
async fn should_not_hand_out_a_secret_recovered_after_its_wallet_was_removed() {
    let alice = Party::new(0xBB, &[(5, 0x45)]);
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 17);
    source.append_exchange(&sealed);
    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    let kept = book_of(&wallet, &alice.id)
        .await
        .exchange(&xavier.id, &sealed.exchange_id)
        .cloned()
        .expect("kept");

    // A restore of the host's store under another key, and a new session
    crypto.store().key = Some([0x77; 32]);
    wallet.identity().forget_key_exchange_wrapping_key();
    let remove = {
        let wallet = Arc::clone(&wallet);
        Box::new(move || {
            let mut wm = wallet
                .identity()
                .core
                .wallet_manager
                .try_write()
                .expect("not held while a page is read");
            wm.remove_wallet(&wallet.wallet_id()).expect("removed");
        }) as Box<dyn FnOnce() + Send>
    };
    *source.on_page.lock().unwrap() = Some(((sealed.bucket, kept.position), remove));
    let refused = wallet
        .identity()
        .key_exchange_secret_from(&source, &alice.id, &kept, &crypto)
        .await;
    assert!(
        matches!(refused, Err(PlatformWalletError::WalletNotFound(_))),
        "{:?}",
        refused.map(|_| ())
    );
}

/// An identity removed while a page of its own was read is named among the identities replaced
/// and read no further: a later page only it needs is not asked for, so its failure cannot end
/// the sync, and the identity the wallet keeps is read to the end.
#[tokio::test]
async fn should_read_no_further_for_an_identity_removed_while_it_was_read() {
    let alice = Party::new(0xBD, &[(5, 0x45)]);
    let bob = Party::new(0xB5, &[(5, 0x47)]);
    let (wallet, _persister) = wallet_of(&[&alice, &bob]).await;
    let crypto = TestCrypto::of(&[&alice, &bob]);
    let mut source = TestSource::new(&[&alice, &bob]);
    let alice_buckets = identity_buckets(alice.row(), alice.column());
    let bob_buckets = identity_buckets(bob.row(), bob.column());
    let alice_only = *alice_buckets
        .difference(&bob_buckets)
        .next()
        .expect("a bucket only Alice reads");
    let bob_only = *bob_buckets
        .difference(&alice_buckets)
        .next()
        .expect("a bucket only Bob reads");
    for _ in 0..3 {
        source.append_noise(alice_only);
    }
    source.append_noise(bob_only);
    source.page_size = 2;
    // Asked for only if Alice is still read after her removal
    *source.failing_page.lock().unwrap() = Some((alice_only, 2));
    let remove = {
        let wallet = Arc::clone(&wallet);
        let alice = alice.id;
        Box::new(move || {
            let handle = wallet.identity();
            let mut info = handle
                .core
                .ledger()
                .try_write()
                .expect("not held while a page is read")
                .unwrap();
            info.identity_manager
                .remove_identity(&alice, &handle.persister)
                .expect("removed");
        }) as Box<dyn FnOnce() + Send>
    };
    *source.on_page.lock().unwrap() = Some(((alice_only, 0), remove));

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced: Alice's second page is not asked for");
    assert_eq!(report.identities_replaced, vec![alice.id]);
    assert_eq!(book_of(&wallet, &bob.id).await.next_position(bob_only), 1);
}

/// An identity removed while a page of its came back empty (a node behind the one that
/// counted) is named and read no further: no keep step follows an empty page, so the sync
/// checks before its next bucket. A later bucket only that identity reads, asked for together
/// with the first and failing, does not end the sync, and the identity the wallet keeps is read.
#[tokio::test]
async fn should_read_no_further_for_an_identity_removed_during_an_empty_page() {
    let alice = Party::new(0xC1, &[(5, 0x45)]);
    let bob = Party::new(0xC2, &[(5, 0x47)]);
    let (wallet, _persister) = wallet_of(&[&alice, &bob]).await;
    let crypto = TestCrypto::of(&[&alice, &bob]);
    let mut source = TestSource::new(&[&alice, &bob]);
    let alice_buckets = identity_buckets(alice.row(), alice.column());
    let bob_buckets = identity_buckets(bob.row(), bob.column());
    let mut alice_only = alice_buckets.difference(&bob_buckets).copied();
    let empty = alice_only.next().expect("a bucket only Alice reads");
    let later = alice_only.next().expect("a later bucket only Alice reads");
    // After Alice's later bucket, so no keep step of Bob's falls between her two buckets
    let bob_only = bob_buckets
        .difference(&alice_buckets)
        .copied()
        .max()
        .expect("a bucket only Bob reads");
    assert!(
        later < bob_only,
        "Bob's bucket comes after Alice's later one"
    );
    for bucket in [empty, later, bob_only] {
        source.append_noise(bucket);
    }
    source.served_below.lock().unwrap().insert(empty, 0);
    // Counts only if Alice is still read after her removal
    *source.failing_page.lock().unwrap() = Some((later, 0));
    *source.on_page.lock().unwrap() = Some(((empty, 0), remove_identity_hook(&wallet, &alice)));

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced: Alice's later bucket is not read");
    assert_eq!(report.identities_replaced, vec![alice.id]);
    assert_eq!(report.entries_not_served.get(&empty), Some(&1));
    assert_eq!(book_of(&wallet, &bob.id).await.next_position(bob_only), 1);
}

/// After a reader is dropped, a shared bucket's next page starts from the readers left: Bob,
/// already past the rest of the bucket, asks for nothing more, so the page only Alice, who was
/// removed, still needed is not asked for.
#[tokio::test]
async fn should_start_a_bucket_from_the_readers_left_after_one_is_dropped() {
    let alice = Party::new(0xC3, &[(5, 0x45)]);
    let bob = Party::new(0xC4, &[(5, 0x47)]);
    let (wallet, _persister) = wallet_of(&[&alice, &bob]).await;
    let crypto = TestCrypto::of(&[&alice, &bob]);
    let mut source = TestSource::new(&[&alice, &bob]);
    let shared = *identity_buckets(alice.row(), alice.column())
        .intersection(&identity_buckets(bob.row(), bob.column()))
        .next()
        .expect("a bucket both read");
    for _ in 0..3 {
        source.append_noise(shared);
    }
    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");

    // Alice's book anew, from 0; Bob stays at 3
    reload_identity(&wallet, &alice)();
    source.page_size = 2;
    // Asked for only if the next page starts from Alice's old cursor
    *source.failing_page.lock().unwrap() = Some((shared, 2));
    *source.on_page.lock().unwrap() = Some(((shared, 0), remove_identity_hook(&wallet, &alice)));
    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced: Bob is past the rest of the bucket");
    assert_eq!(report.identities_replaced, vec![alice.id]);
    assert_eq!(book_of(&wallet, &bob.id).await.next_position(shared), 3);
}

/// Removes `party` from `wallet`: a hook for a read that is outstanding.
pub(crate) fn remove_identity_hook(
    wallet: &Arc<PlatformWallet>,
    party: &Party,
) -> Box<dyn FnOnce() + Send> {
    let wallet = Arc::clone(wallet);
    let id = party.id;
    Box::new(move || {
        let handle = wallet.identity();
        let mut info = handle
            .core
            .ledger()
            .try_write()
            .expect("not held while a page is read")
            .unwrap();
        info.identity_manager
            .remove_identity(&id, &handle.persister)
            .expect("removed");
    })
}

/// Removes `party` from `wallet` and loads it again, as a host's rediscovery would: a hook for
/// a read that is outstanding.
pub(crate) fn reload_identity(
    wallet: &Arc<PlatformWallet>,
    party: &Party,
) -> Box<dyn FnOnce() + Send> {
    let wallet = Arc::clone(wallet);
    let identity = party.identity();
    Box::new(move || {
        let handle = wallet.identity();
        let mut info = handle
            .core
            .ledger()
            .try_write()
            .expect("not held while a page is read")
            .unwrap();
        info.identity_manager
            .remove_identity(&identity.id(), &handle.persister)
            .expect("removed");
        info.identity_manager
            .add_identity(identity, 0, wallet.wallet_id(), &handle.persister)
            .expect("loaded again");
    })
}

/// A book loaded again while its first page was read, from position 0 as the old book's, is
/// still not the book the page was read for: nothing of the page, its exchange included, is kept
/// for it, and the next sync keeps the exchange.
#[tokio::test]
async fn should_keep_nothing_for_a_book_loaded_again_at_the_same_cursor() {
    let alice = Party::new(0xBC, &[(5, 0x45)]);
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 19);
    source.append_exchange(&sealed);
    *source.on_page.lock().unwrap() = Some(((sealed.bucket, 0), reload_identity(&wallet, &alice)));

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 0);
    assert_eq!(
        report.identities_replaced,
        vec![alice.id],
        "the interruption is reported"
    );
    let book = book_of(&wallet, &alice.id).await;
    assert_eq!(book.next_position(sealed.bucket), 0);
    assert!(book.exchanges().is_empty());

    let report = wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    assert_eq!(report.exchanges_opened, 1);
    assert!(
        report.identities_replaced.is_empty(),
        "the retry reads to the end"
    );
    assert!(book_of(&wallet, &alice.id)
        .await
        .exchange(&xavier.id, &sealed.exchange_id)
        .is_some());
}

/// A secret is handed out only while the wallet and the identity are still held: an identity
/// removed while a lost copy's entry was read again, or a wallet removed while the store gave
/// the wrapping key, ends the call with that removal.
#[tokio::test]
async fn should_not_hand_out_a_secret_once_its_wallet_or_identity_is_removed() {
    let alice = Party::new(0xBD, &[(5, 0x45)]);
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 23);
    source.append_exchange(&sealed);
    let kept_by = |wallet: Arc<PlatformWallet>| async move {
        book_of(&wallet, &alice.id)
            .await
            .exchange(&xavier.id, &sealed.exchange_id)
            .cloned()
            .expect("kept")
    };

    // The identity removed while the entry of a lost copy is read again
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    let kept = kept_by(Arc::clone(&wallet)).await;
    crypto.store().key = Some([0x77; 32]);
    wallet.identity().forget_key_exchange_wrapping_key();
    let remove_identity = {
        let wallet = Arc::clone(&wallet);
        let id = alice.id;
        Box::new(move || {
            let handle = wallet.identity();
            let mut info = handle
                .core
                .ledger()
                .try_write()
                .expect("not held while a page is read")
                .unwrap();
            info.identity_manager
                .remove_identity(&id, &handle.persister)
                .expect("removed");
        }) as Box<dyn FnOnce() + Send>
    };
    *source.on_page.lock().unwrap() = Some(((sealed.bucket, kept.position), remove_identity));
    let refused = wallet
        .identity()
        .key_exchange_secret_from(&source, &alice.id, &kept, &crypto)
        .await;
    assert!(
        matches!(refused, Err(PlatformWalletError::IdentityNotFound(id)) if id == alice.id),
        "{:?}",
        refused.map(|_| ())
    );

    // The identity removed and loaded again while the entry of a lost copy is read again: its
    // new book is not the one the call started from
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    let kept = kept_by(Arc::clone(&wallet)).await;
    crypto.store().key = Some([0x77; 32]);
    wallet.identity().forget_key_exchange_wrapping_key();
    *source.on_page.lock().unwrap() = Some((
        (sealed.bucket, kept.position),
        reload_identity(&wallet, &alice),
    ));
    let refused = wallet
        .identity()
        .key_exchange_secret_from(&source, &alice.id, &kept, &crypto)
        .await;
    assert!(
        matches!(refused, Err(PlatformWalletError::IdentityNotFound(id)) if id == alice.id),
        "{:?}",
        refused.map(|_| ())
    );
    assert!(
        book_of(&wallet, &alice.id).await.exchanges().is_empty(),
        "the new book keeps no rewrap"
    );

    // The wallet removed while the store gives the wrapping key
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    let kept = kept_by(Arc::clone(&wallet)).await;
    wallet.identity().forget_key_exchange_wrapping_key();
    crypto.store().on_read = Some({
        let wallet = Arc::clone(&wallet);
        Box::new(move || {
            let mut wm = wallet
                .identity()
                .core
                .wallet_manager
                .try_write()
                .expect("not held while the store is read");
            wm.remove_wallet(&wallet.wallet_id()).expect("removed");
        })
    });
    let refused = wallet
        .identity()
        .key_exchange_secret_from(&source, &alice.id, &kept, &crypto)
        .await;
    assert!(
        matches!(refused, Err(PlatformWalletError::WalletNotFound(_))),
        "{:?}",
        refused.map(|_| ())
    );
}

/// An exchange handed out by `find_key_exchange` from a book replaced since, the identity
/// removed and loaded again, is not answered for: its secret is refused as not kept, before the
/// store or the network is asked. Once a sync has read the new book, it opens.
#[tokio::test]
async fn should_answer_only_for_an_exchange_the_current_book_keeps() {
    let alice = Party::new(0xBE, &[(5, 0x45)]);
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice, &xavier]);
    let sealed = xavier.write_to(&alice, 5, 29);
    source.append_exchange(&sealed);
    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    let found = wallet
        .identity()
        .find_key_exchange(&alice.id, &xavier.identity(), APPENDED_AT)
        .await
        .expect("read")
        .expect("found");

    reload_identity(&wallet, &alice)();
    let pages = source.pages_read().len();
    let refused = wallet
        .identity()
        .key_exchange_secret_from(&source, &alice.id, &found, &crypto)
        .await
        .expect_err("the new book does not keep it");
    assert!(
        matches!(
            refused,
            PlatformWalletError::KeyExchangeNotKept { owner_id, bucket, position }
                if owner_id == alice.id && bucket == found.bucket && position == found.position
        ),
        "{refused:?}"
    );
    assert!(refused.is_retryable());
    assert_eq!(source.pages_read().len(), pages, "nothing read for it");

    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");
    let secret = wallet
        .identity()
        .key_exchange_secret_from(&source, &alice.id, &found, &crypto)
        .await
        .expect("kept again");
    assert_eq!(*secret, *sealed.shared_secret);
}

/// Runs `future` until it reaches the page its source stalls on (`stall_entered`). Fails when it
/// finishes first; the bound only keeps a broken run from hanging.
pub(crate) async fn run_into_stall<F: Future + Unpin>(future: &mut F, stall_entered: &Notify) {
    timeout(Duration::from_secs(30), async {
        tokio::select! {
            _ = future => panic!("finished before the page it stalls on"),
            _ = stall_entered.notified() => {}
        }
    })
    .await
    .expect("reaches the page it stalls on");
}

/// Polls `future` again and again, yielding between polls, and checks it still waits: nothing
/// the tests' sources do takes time, so a future that could run would have. No clock is read,
/// so a slow runner changes nothing.
pub(crate) async fn assert_waits<F: Future + Unpin>(future: &mut F, what: &str) {
    for _ in 0..64 {
        assert!(futures::poll!(&mut *future).is_pending(), "{what}");
        tokio::task::yield_now().await;
    }
}

/// Key exchange syncs of one wallet run one at a time: a second waits while the first reads, a
/// first dropped while it waits on a page lets the second run, and a sync that fails lets the
/// next one run.
#[tokio::test]
async fn should_run_one_sync_at_a_time_and_let_the_next_run_after_a_failure_or_a_drop() {
    let alice = Party::new(0xBF, &[(5, 0x45)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice]);
    let bucket = key_exchange_bucket(0, alice.column());
    source.append_noise(bucket);
    *source.stall_page.lock().unwrap() = Some((bucket, 0));
    let identity = wallet.identity();

    {
        let mut first = Box::pin(identity.sync_key_exchanges_from(&source, &crypto));
        let mut second = Box::pin(identity.sync_key_exchanges_from(&source, &crypto));
        run_into_stall(&mut first, &source.stall_entered).await;
        assert_waits(&mut second, "the second waits for the first").await;
        assert_eq!(
            source.pages_read(),
            vec![(bucket, 0)],
            "only the first read"
        );

        // Dropped while it waits: the second runs
        drop(first);
        let report = timeout(Duration::from_secs(5), &mut second)
            .await
            .expect("runs once the first is dropped")
            .expect("synced");
        assert_eq!(report.entries_read, 1);
    }

    // A sync that fails lets the next one run
    source.append_noise(bucket);
    *source.failing_page.lock().unwrap() = Some((bucket, 1));
    assert!(identity
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .is_err());
    *source.failing_page.lock().unwrap() = None;
    let report = timeout(
        Duration::from_secs(5),
        identity.sync_key_exchanges_from(&source, &crypto),
    )
    .await
    .expect("runs after the failure")
    .expect("synced");
    assert_eq!(report.entries_read, 1);
}

/// `book` with the wraps of its exchanges' secrets blanked: a wrap is random, so two wallets that
/// read the same differ in nothing else.
pub(crate) fn without_wraps(mut book: KeyExchangeBook) -> KeyExchangeBook {
    for exchange in book.exchanges.values_mut() {
        exchange.wrapped_secret = blank_wrap();
    }
    book
}

fn blank_wrap() -> WrappedKeyExchangeSecret {
    WrappedKeyExchangeSecret::from_bytes([0; WRAPPED_KEY_EXCHANGE_SECRET_LEN])
}

/// What `persister` was given of the key exchanges and the documents under them, a changeset per
/// page kept, in the order they were, with the wraps blanked as [`without_wraps`] does.
pub(crate) fn pages_kept(persister: &RecordingPersister) -> Vec<KeyExchangeChangeSet> {
    persister
        .stored_changesets()
        .into_iter()
        .filter_map(|changeset| changeset.key_exchanges)
        .map(|mut kept| {
            for record in &mut kept.exchanges {
                record.exchange.wrapped_secret = blank_wrap();
            }
            kept
        })
        .collect()
}

/// The pages of the buckets with new entries are asked for `MAX_BUCKET_PAGES_IN_FLIGHT` at a
/// time, never more, and each of the buckets once. A bucket's later pages are asked for alone.
#[tokio::test]
async fn should_ask_for_the_pages_of_a_fixed_number_of_buckets_at_once() {
    let alice = Party::new(0xA0, &[(5, 0x45)]);
    let (wallet, _persister) = wallet_of(&[&alice]).await;
    let crypto = TestCrypto::of(&[&alice]);
    let mut source = TestSource::new(&[&alice]);
    source.in_flight.latest_first = true.into();
    source.page_size = 1;
    let buckets = identity_buckets(alice.row(), alice.column());
    for bucket in &buckets {
        source.append_noise(*bucket);
    }
    let longer = *buckets.first().expect("a bucket");
    source.append_noise(longer);

    wallet
        .identity()
        .sync_key_exchanges_from(&source, &crypto)
        .await
        .expect("synced");

    let first_pages = buckets.iter().map(|bucket| (*bucket, 0));
    let mut expected: Vec<(u8, u64)> = first_pages.chain([(longer, 1)]).collect();
    let mut asked = source.pages_read();
    let with_each = source.in_flight.with_each();
    assert_eq!(with_each.iter().max(), Some(&MAX_BUCKET_PAGES_IN_FLIGHT));
    let later_page = asked.iter().position(|page| *page == (longer, 1));
    assert_eq!(with_each[later_page.expect("asked for")], 1);
    asked.sort_unstable();
    expected.sort_unstable();
    assert_eq!(asked, expected);
}

/// However many pages are asked for at once, and whichever answers first, a sync keeps the same
/// pages in the same order: with exchanges in two buckets among noise, a bucket of more than one
/// page, a page that fails, the sync after it, and one with nothing new. One page at a time is
/// the measure.
#[tokio::test]
async fn should_keep_the_same_exchanges_whatever_number_of_pages_is_in_flight() {
    let alice = Party::new(0xAA, &[(5, 0x45)]);
    let xavier = Party::new(0xC4, &[(5, 0x48)]);
    let received = xavier.write_to(&alice, 5, 1);
    let sent = alice.write_to(&xavier, 5, 2);
    let (lower, higher) = if received.bucket < sent.bucket {
        (&received, &sent)
    } else {
        (&sent, &received)
    };
    for failing in [(lower.bucket, 1), (higher.bucket, 0), (higher.bucket, 1)] {
        let mut one_at_a_time = None;
        for pages_in_flight in [0, 1, 2, MAX_BUCKET_PAGES_IN_FLIGHT, 256] {
            let (wallet, persister) = wallet_of(&[&alice]).await;
            let crypto = TestCrypto::of(&[&alice]);
            let mut source = TestSource::new(&[&alice, &xavier]);
            source.in_flight.latest_first = true.into();
            source.page_size = 1;
            for bucket in identity_buckets(alice.row(), alice.column()) {
                source.append_noise(bucket);
            }
            source.append_exchange(lower);
            source.append_exchange(higher);
            let mut found = Vec::new();
            for failing in [Some(failing), None, None] {
                *source.failing_page.lock().unwrap() = failing;
                let report = wallet
                    .identity()
                    .sync_key_exchanges_unlocked(&source, &crypto, pages_in_flight)
                    .await
                    .map(|synced| (synced.report, synced.counted_at))
                    .map_err(|error| error.to_string());
                assert_eq!(report.is_err(), failing.is_some(), "{report:?}");
                let book = without_wraps(book_of(&wallet, &alice.id).await);
                let read_to = {
                    let handle = wallet.identity();
                    let info = handle.core.ledger().read().await.unwrap();
                    let managed = info.identity_manager.managed_identity(&alice.id);
                    managed.expect("held").key_exchange_requests_read().clone()
                };
                found.push((report, book, pages_kept(&persister), read_to));
            }
            let after_the_failure = &found[0].1;
            assert_eq!(after_the_failure.next_position(failing.0), failing.1);
            assert_eq!(after_the_failure.exchanges_read_to(), None);
            assert_eq!(found[1].1.exchanges().len(), 2);
            let mut pages = source.pages_read();
            // Asked for in vain when the page failed, and again by the next sync
            pages.sort_unstable();
            pages.dedup();
            let found = (found, pages);
            assert_eq!(*one_at_a_time.get_or_insert_with(|| found.clone()), found);
        }
    }
}
