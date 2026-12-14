use super::*;
use crate::changeset::{
    ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::events::{EventHandler, PlatformEventHandler};
use crate::wallet::identity::network::SeedCryptoProvider;
use crate::wallet::platform_wallet::{PlatformWallet, WalletId};
use crate::PlatformWalletManager;
use dash_sdk::error::ContextProviderError;
use dash_sdk::platform::private_document_entries::{
    PrivateDocumentEntriesQuery, PrivateDocumentEntry,
};
use dash_sdk::platform::ContextProvider;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use dpp::data_contract::document_type::definition::DocumentTypeDefinition;
use dpp::data_contract::document_type::encode_private_document_payload;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::TokenConfiguration;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{KeyType, SecurityLevel};
use dpp::platform_value::string_encoding::Encoding;
use dpp::platform_value::{to_value, BinaryData};
use dpp::version::PlatformVersion;
use dpp::version::TryFromPlatformVersioned;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use platform_encryption::{
    private_document_outgoing_viewing_key, seal_private_document_entry,
    PrivateDocumentEnvelopeError, PrivateDocumentRecipient, PrivateDocumentSender,
    PrivateDocumentTarget,
};
use secp256k1::PublicKey;
use serde_json::json;
use std::sync::{Arc, Mutex};

/// The reader reads bucket 0 alone, so a type of more than one bucket is refused rather
/// than reported read whole; a type without buckets, or of one, passes.
#[test]
fn should_refuse_to_read_a_private_type_of_buckets() {
    let platform_version = PlatformVersion::latest();
    let contract_in = |buckets: Option<u16>| {
        let contract = DataContract::from_value(
            to_value(json!({
                "$formatVersion": "1",
                "id": Identifier::from([7; 32]).to_string(Encoding::Base58),
                "ownerId": Identifier::from([8; 32]).to_string(Encoding::Base58),
                "version": 1,
                "documentSchemas": {
                    "secret": {
                        "type": "object",
                        "private": { "entrySize": 585 },
                        "documentsMutable": false,
                        "canBeDeleted": false,
                        "properties": { "a": { "type": "u8", "position": 0 } },
                        "additionalProperties": false
                    }
                }
            }))
            .expect("the contract converts"),
            true,
            platform_version,
        )
        .expect("the contract registers");
        let mut definitions = DataContractInSerializationFormat::try_from_platform_versioned(
            contract,
            platform_version,
        )
        .expect("the contract serializes")
        .try_as_definitions(platform_version)
        .expect("the schemas read as definitions");
        if let Some(DocumentTypeDefinition::V0(secret)) =
            definitions.document_definitions.get_mut("secret")
        {
            secret.private.as_mut().expect("private").buckets = buckets;
        }
        DataContract::try_from_platform_versioned(
            DataContractInSerializationFormat::V3(definitions),
            true,
            &mut vec![],
            platform_version,
        )
        .expect("the contract registers")
    };
    let id = Identifier::from([7; 32]);
    for buckets in [None, Some(1)] {
        ensure_one_private_document_bucket(&contract_in(buckets), id, "secret")
            .unwrap_or_else(|error| panic!("{buckets:?}: {error}"));
    }
    let error = ensure_one_private_document_bucket(&contract_in(Some(16)), id, "secret")
        .expect_err("a type of 16 buckets is refused");
    assert!(
        matches!(error, PlatformWalletError::InvalidParameter(ref message) if message.contains("16 buckets")),
        "{error}"
    );
}

pub(crate) const ALICE_PHRASE: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon \
                                abandon abandon abandon about";
pub(crate) const BOB_PHRASE: &str =
    "legal winner thank year wave sausage worth useful legal winner thank yellow";
pub(crate) const ALICE: [u8; 32] = [0xA1; 32];
const CAROL: [u8; 32] = [0xC2; 32];
const DAVE: [u8; 32] = [0xD3; 32];
pub(crate) const CONTRACT_ID: [u8; 32] = [7; 32];
pub(crate) const TYPE_NAME: &str = "secret";
pub(crate) const ENTRY_SIZE: usize = 400;
const BLOCK_TIME_MS: u64 = 1_700_000_000_000;
const SIGNING_KEY_ID: KeyID = 0;
pub(crate) const ENCRYPTION_KEY_ID: KeyID = 1;
pub(crate) const DECRYPTION_KEY_ID: KeyID = 2;

/// A backend that keeps nothing.
pub(crate) struct NoPersistence;

impl PlatformWalletPersistence for NoPersistence {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

struct NoopEventHandler;
impl EventHandler for NoopEventHandler {}
impl PlatformEventHandler for NoopEventHandler {}

/// A context provider holding the test contract, or nothing. A contract
/// it is given takes its place, or, when `promoted` is set, `promoted`
/// does, as if another operation gave it a newer one meanwhile.
struct HeldContract {
    held: Mutex<Option<Arc<DataContract>>>,
    promoted: Option<Arc<DataContract>>,
}

impl ContextProvider for HeldContract {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _platform_version: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok(self
            .held
            .lock()
            .expect("the lock")
            .as_ref()
            .filter(|held| held.id() == *id)
            .cloned())
    }

    fn register_data_contract(&self, contract: Arc<DataContract>) {
        *self.held.lock().expect("the lock") = Some(self.promoted.clone().unwrap_or(contract));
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

/// The test contract, version 1: the private `secret` type, a required
/// `text` and an optional `count`, and the public `note` type.
pub(crate) fn contract() -> DataContract {
    contract_at(1)
}

/// The test contract at `version`. From version 2 the `secret` type has an
/// optional `mood` too, appended as a compatible update appends one, and
/// from version 3 an optional `tag` after it.
fn contract_at(version: u32) -> DataContract {
    let mut secret_properties = json!({
        "text": {
            "type": "string",
            "minLength": 3,
            "maxLength": 40,
            "position": 0
        },
        "count": {
            "type": "integer",
            "minimum": 0,
            "maximum": 255,
            "position": 1
        }
    });
    if version >= 2 {
        secret_properties["mood"] = json!({
            "type": "string",
            "maxLength": 10,
            "position": 2
        });
    }
    if version >= 3 {
        secret_properties["tag"] = json!({
            "type": "string",
            "maxLength": 10,
            "position": 3
        });
    }
    DataContract::from_value(
        to_value(json!({
            "$formatVersion": "1",
            "id": Identifier::from(CONTRACT_ID).to_string(Encoding::Base58),
            "ownerId": Identifier::from([8; 32]).to_string(Encoding::Base58),
            "version": version,
            "documentSchemas": {
                "secret": {
                    "type": "object",
                    "private": { "entrySize": ENTRY_SIZE },
                    "documentsMutable": false,
                    "canBeDeleted": false,
                    "properties": secret_properties,
                    "required": ["text"],
                    "additionalProperties": false
                },
                "note": {
                    "type": "object",
                    "properties": {
                        "text": { "type": "string", "maxLength": 63, "position": 0 }
                    },
                    "additionalProperties": false
                }
            }
        }))
        .expect("the contract converts"),
        true,
        PlatformVersion::latest(),
    )
    .expect("the contract registers")
}

pub(crate) fn seed(phrase: &str) -> [u8; 64] {
    *Mnemonic::from_phrase(phrase)
        .expect("test mnemonic")
        .to_seed("")
}

/// The secret key `key_id` of identity index 0 of `phrase`'s seed.
pub(crate) fn identity_secret_key(phrase: &str, key_id: KeyID) -> SecretKey {
    let wallet = key_wallet::wallet::Wallet::from_seed_bytes(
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

/// The identity `id` whose keys are those of identity index 0 of
/// `phrase`'s seed: its signing key 0 and, with `scanning_keys`, its
/// encryption key 1 and decryption key 2.
pub(crate) fn identity(phrase: &str, id: [u8; 32], scanning_keys: bool) -> Identity {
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
    let mut keys = vec![key(
        SIGNING_KEY_ID,
        Purpose::AUTHENTICATION,
        SecurityLevel::HIGH,
    )];
    if scanning_keys {
        keys.push(key(
            ENCRYPTION_KEY_ID,
            Purpose::ENCRYPTION,
            SecurityLevel::MEDIUM,
        ));
        keys.push(key(
            DECRYPTION_KEY_ID,
            Purpose::DECRYPTION,
            SecurityLevel::MEDIUM,
        ));
    }
    Identity::V0(IdentityV0 {
        id: Identifier::from(id),
        public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
        balance: 0,
        revision: 0,
    })
}

/// A wallet of `phrase` holding `own` at identity index 0, on a mock SDK
/// whose context provider holds the test contract, which a fetch of it
/// also answers.
pub(crate) async fn wallet(
    phrase: &str,
    own: &Identity,
) -> (PlatformWalletManager<NoPersistence>, Arc<PlatformWallet>) {
    wallet_with(phrase, own, Some(contract()), Some(contract())).await
}

/// [`wallet`], its context provider holding `held`, or nothing, and a fetch
/// of the contract answered with `proved`, or not answered at all.
async fn wallet_with(
    phrase: &str,
    own: &Identity,
    held: Option<DataContract>,
    proved: Option<DataContract>,
) -> (PlatformWalletManager<NoPersistence>, Arc<PlatformWallet>) {
    wallet_on_provider(
        phrase,
        own,
        HeldContract {
            held: Mutex::new(held.map(Arc::new)),
            promoted: None,
        },
        proved,
    )
    .await
}

/// [`wallet_with`], on the context provider `provider`.
async fn wallet_on_provider(
    phrase: &str,
    own: &Identity,
    provider: HeldContract,
    proved: Option<DataContract>,
) -> (PlatformWalletManager<NoPersistence>, Arc<PlatformWallet>) {
    wallet_on_backend(Arc::new(NoPersistence), phrase, own, provider, proved).await
}

/// [`wallet`], on the backend `persistence`: one that keeps the shielded
/// viewing keys lets the wallet bind a shielded account.
#[cfg(feature = "shielded")]
pub(crate) async fn wallet_keeping<P: PlatformWalletPersistence + 'static>(
    persistence: Arc<P>,
    phrase: &str,
    own: &Identity,
) -> (PlatformWalletManager<P>, Arc<PlatformWallet>) {
    wallet_on_backend(
        persistence,
        phrase,
        own,
        HeldContract {
            held: Mutex::new(Some(Arc::new(contract()))),
            promoted: None,
        },
        Some(contract()),
    )
    .await
}

/// [`wallet_on_provider`], on the backend `persistence`.
async fn wallet_on_backend<P: PlatformWalletPersistence + 'static>(
    persistence: Arc<P>,
    phrase: &str,
    own: &Identity,
    provider: HeldContract,
    proved: Option<DataContract>,
) -> (PlatformWalletManager<P>, Arc<PlatformWallet>) {
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(PlatformVersion::latest())
        .with_context_provider(provider)
        .build()
        .expect("mock sdk");
    if let Some(proved) = proved {
        sdk.mock()
            .expect_fetch(Identifier::from(CONTRACT_ID), Some(proved))
            .await
            .expect("contract expectation");
    }
    let manager =
        PlatformWalletManager::new(Arc::new(sdk), persistence, Arc::new(NoopEventHandler));
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed(phrase),
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("wallet");
    {
        let iw = wallet.identity();
        let mut wm = iw.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&wallet.wallet_id())
            .expect("wallet info");
        info.identity_manager
            .add_identity(own.clone(), 0, wallet.wallet_id(), &iw.persister)
            .expect("own identity");
    }
    (manager, wallet)
}

/// `wallet`'s mock answers the page of the test store from `start` with
/// `entries`, of a store of `total` entries in chunks of two.
pub(crate) async fn serve_page(
    wallet: &PlatformWallet,
    start: u64,
    entries: Vec<Vec<u8>>,
    total: u64,
) {
    let mut sdk = (*wallet.identity().sdk).clone();
    let page = PrivateDocumentEntries {
        chunk_power: Some(1),
        entries: entries
            .into_iter()
            .zip(start..)
            .map(|(data, position)| PrivateDocumentEntry {
                position,
                block_height: 10 + position,
                block_time_ms: BLOCK_TIME_MS + position,
                data,
            })
            .collect(),
        total_count: total,
    };
    sdk.mock()
        .expect_fetch(
            PrivateDocumentEntriesQuery::new(Identifier::from(CONTRACT_ID), TYPE_NAME, start),
            Some(page),
        )
        .await
        .expect("page expectation");
}

/// The payload of a `secret` entry holding `properties`, unchecked against
/// the schema.
fn payload(properties: serde_json::Value) -> Vec<u8> {
    payload_under(&contract(), properties)
}

/// [`payload`], encoded as `contract`'s `secret` type writes it.
fn payload_under(contract: &DataContract, properties: serde_json::Value) -> Vec<u8> {
    encode_private_document_payload(
        contract
            .document_type_for_name(TYPE_NAME)
            .expect("the type"),
        to_value(properties)
            .expect("the properties convert")
            .into_btree_string_map()
            .expect("a map"),
    )
    .expect("the payload encodes")
}

/// An entry of the test store carrying `payload` to the key
/// `recipient_key` of `recipient`, from `sender`, sealed with the outgoing
/// viewing key of `outgoing_secret`.
fn seal(
    recipient: [u8; 32],
    recipient_key: &SecretKey,
    sender: &PrivateDocumentSender,
    outgoing_secret: &SecretKey,
    payload: &[u8],
    seed: u8,
) -> Vec<u8> {
    seal_private_document_entry(
        &PrivateDocumentTarget {
            contract_id: CONTRACT_ID,
            document_type_name: TYPE_NAME,
        },
        ENTRY_SIZE,
        &PrivateDocumentRecipient {
            identity_id: recipient,
            public_key: &PublicKey::from_secret_key(recipient_key),
        },
        sender,
        payload,
        &private_document_outgoing_viewing_key(&outgoing_secret.to_secret_bytes()),
        &[seed; 32],
    )
    .expect("the payload fits")
}

fn other_key(byte: u8) -> SecretKey {
    SecretKey::from_secret_bytes([byte; 32]).expect("a valid secret key")
}

/// A read opens what is sealed to the wallet's identity, recovers what it
/// sealed, reads each payload against the type's schema, and passes over
/// the rest.
#[tokio::test]
async fn should_read_the_entries_a_wallet_s_identity_received_and_sent() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let alice_decryption = identity_secret_key(ALICE_PHRASE, DECRYPTION_KEY_ID);
    let alice_encryption = identity_secret_key(ALICE_PHRASE, ENCRYPTION_KEY_ID);
    let carol_key = other_key(0xC0);
    let entries = vec![
        // 0: to Alice's decryption key, from Carol, who names herself.
        seal(
            ALICE,
            &alice_decryption,
            &PrivateDocumentSender::DeniableMac {
                identity_id: CAROL,
                key_id: 4,
                secret_key: &carol_key,
            },
            &carol_key,
            &payload(json!({ "text": "hello Alice", "count": 3 })),
            1,
        ),
        // 1: between two others.
        seal(
            DAVE,
            &other_key(0xD0),
            &PrivateDocumentSender::Anonymous,
            &carol_key,
            &payload(json!({ "text": "not for Alice" })),
            2,
        ),
    ];
    serve_page(&wallet, 0, entries, 4).await;
    let entries = vec![
        // 2: from Alice to Dave, sealed with her encryption key's
        // outgoing viewing key.
        seal(
            DAVE,
            &other_key(0xD0),
            &PrivateDocumentSender::Anonymous,
            &alice_encryption,
            &payload(json!({ "text": "hello Dave" })),
            3,
        ),
        // 3: to Alice's encryption key, anonymous, its text shorter than
        // the schema allows.
        seal(
            ALICE,
            &alice_encryption,
            &PrivateDocumentSender::Anonymous,
            &carol_key,
            &payload(json!({ "text": "no" })),
            4,
        ),
    ];
    serve_page(&wallet, 2, entries, 4).await;
    let crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);

    let read = wallet
        .identity()
        .read_private_document_entries(
            &crypto,
            Identifier::from(CONTRACT_ID),
            TYPE_NAME,
            None,
            usize::MAX,
        )
        .await
        .expect("the store reads");

    assert_eq!(read.identities, vec![Identifier::from(ALICE)]);
    assert_eq!(read.pages_read, 2);
    assert_eq!(
        (read.cursor.position, read.cursor.proved_total_count),
        (4, Some(4))
    );
    assert!(read.complete);
    assert!(!read.restarted);
    assert_eq!(read.rejected, vec![]);
    assert_eq!(
        read.entries
            .iter()
            .map(|entry| (
                entry.position,
                entry.direction,
                entry.wallet_key_id,
                entry.recipient_identity_id,
                entry.claimed_sender,
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                0,
                PrivateDocumentDirection::Received,
                DECRYPTION_KEY_ID,
                Identifier::from(ALICE),
                Some((Identifier::from(CAROL), 4)),
            ),
            (
                2,
                PrivateDocumentDirection::Sent,
                ENCRYPTION_KEY_ID,
                Identifier::from(DAVE),
                None,
            ),
            (
                3,
                PrivateDocumentDirection::Received,
                ENCRYPTION_KEY_ID,
                Identifier::from(ALICE),
                None,
            ),
        ]
    );
    let received = &read.entries[0];
    assert_eq!(received.wallet_identity_id, Identifier::from(ALICE));
    assert_eq!(received.auth_mode, PrivateDocumentAuthMode::DeniableMac);
    assert_eq!(
        (received.block_height, received.block_time_ms),
        (10, BLOCK_TIME_MS)
    );
    let properties = received.properties.as_ref().expect("a valid payload");
    assert_eq!(
        properties.get("text"),
        Some(&Value::Text("hello Alice".to_string()))
    );
    assert_eq!(
        properties
            .get("count")
            .map(|count| count.to_integer::<u64>().expect("an integer")),
        Some(3)
    );
    assert_eq!(properties.len(), 2);
    assert_eq!(
        read.entries[1].properties,
        Ok(BTreeMap::from([(
            "text".to_string(),
            Value::Text("hello Dave".to_string())
        )]))
    );
    let refused = read.entries[2]
        .properties
        .as_ref()
        .expect_err("a text shorter than the schema's minimum");
    assert!(refused.contains("text"), "{refused}");
}

/// The entry from Carol, anonymous, to Alice's decryption key, carrying
/// `payload`.
fn to_alice(payload: &[u8], seed: u8) -> Vec<u8> {
    seal(
        ALICE,
        &identity_secret_key(ALICE_PHRASE, DECRYPTION_KEY_ID),
        &PrivateDocumentSender::Anonymous,
        &other_key(0xC0),
        payload,
        seed,
    )
}

/// Reads the test store for `wallet` with Alice's seed from `from`, at
/// most `max_pages` pages.
async fn read_from(
    wallet: &PlatformWallet,
    from: Option<PrivateDocumentCursor>,
    max_pages: usize,
) -> PrivateDocumentRead {
    let crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
    wallet
        .identity()
        .read_private_document_entries(
            &crypto,
            Identifier::from(CONTRACT_ID),
            TYPE_NAME,
            from,
            max_pages,
        )
        .await
        .expect("the store reads")
}

/// A read stops at `max_pages`, short of the store's end, and a read from
/// its cursor reaches the end.
#[tokio::test]
async fn should_read_on_from_the_cursor_a_bounded_read_stopped_at() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let hello = payload(json!({ "text": "hello Alice" }));
    serve_page(
        &wallet,
        0,
        vec![to_alice(&hello, 1), to_alice(&hello, 2)],
        3,
    )
    .await;
    serve_page(&wallet, 2, vec![to_alice(&hello, 3)], 3).await;

    let first = read_from(&wallet, None, 1).await;
    assert_eq!(
        (
            first.pages_read,
            first.cursor.position,
            first.cursor.proved_total_count
        ),
        (1, 2, Some(3))
    );
    assert!(!first.complete);
    assert_eq!(first.entries.len(), 2);

    let rest = read_from(&wallet, Some(first.cursor), 1).await;
    assert_eq!((rest.pages_read, rest.cursor.position), (1, 3));
    assert!(rest.complete);
    assert!(!rest.restarted);
    assert_eq!(
        rest.entries
            .iter()
            .map(|entry| entry.position)
            .collect::<Vec<_>>(),
        vec![2]
    );

    // Nothing was appended since: the read from the end is complete and
    // holds nothing.
    serve_page(&wallet, 3, vec![], 3).await;
    let end = read_from(&wallet, Some(rest.cursor), usize::MAX).await;
    assert_eq!((end.pages_read, end.cursor.position), (1, 3));
    assert!(end.complete);
    assert_eq!(end.entries, vec![]);
}

/// A read from a cursor that proved a store of 5 entries, served a page
/// from a node behind whose store ends at 4, does not take 4 for the end:
/// the store is still known to hold position 4.
#[tokio::test]
async fn should_keep_a_read_incomplete_below_a_store_size_an_earlier_read_proved() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let hello = payload(json!({ "text": "hello Alice" }));
    serve_page(
        &wallet,
        0,
        vec![to_alice(&hello, 1), to_alice(&hello, 2)],
        5,
    )
    .await;
    serve_page(
        &wallet,
        2,
        vec![to_alice(&hello, 3), to_alice(&hello, 4)],
        4,
    )
    .await;

    let first = read_from(&wallet, None, 1).await;
    assert_eq!(first.cursor.proved_total_count, Some(5));
    assert!(!first.complete);

    let behind = read_from(&wallet, Some(first.cursor), 1).await;
    assert_eq!(behind.cursor.position, 4);
    assert_eq!(behind.cursor.proved_total_count, Some(5));
    assert!(!behind.complete, "position 4 is known to exist");
}

/// Once the wallet's keys differ from those a cursor was read with, the
/// next read starts over from the store's start and says so: the
/// positions read before may hold entries the new keys open.
#[tokio::test]
async fn should_read_from_the_start_again_once_the_wallet_s_keys_change() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let hello = payload(json!({ "text": "hello Alice" }));
    serve_page(
        &wallet,
        0,
        vec![to_alice(&hello, 1), to_alice(&hello, 2)],
        2,
    )
    .await;
    let read_with_other_keys = PrivateDocumentCursor {
        position: 2,
        proved_total_count: Some(2),
        key_set: [9; 32],
        store: test_store(),
    };

    let read = read_from(&wallet, Some(read_with_other_keys), usize::MAX).await;

    assert!(read.restarted);
    assert_eq!(
        read.entries
            .iter()
            .map(|entry| entry.position)
            .collect::<Vec<_>>(),
        vec![0, 1]
    );
    assert_eq!(read.cursor.position, 2);
    assert_ne!(read.cursor.key_set, [9; 32]);
    assert!(read.complete);
}

/// A payload written under a newer version of the type, which gained an
/// optional property, does not read under the contract the provider
/// holds: the read fetches the contract and reads it under the newer one.
/// A payload the newer schema refuses is still refused.
#[tokio::test]
async fn should_read_a_payload_written_under_a_newer_version_of_the_type() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) =
        wallet_with(ALICE_PHRASE, &alice, Some(contract()), Some(contract_at(2))).await;
    let newer = contract_at(2);
    serve_page(
        &wallet,
        0,
        vec![
            to_alice(
                &payload_under(&newer, json!({ "text": "hello Alice", "mood": "happy" })),
                1,
            ),
            to_alice(&payload_under(&newer, json!({ "text": "no" })), 2),
        ],
        2,
    )
    .await;

    let read = read_from(&wallet, None, usize::MAX).await;

    let properties = read.entries[0]
        .properties
        .as_ref()
        .expect("read under the newer type");
    assert_eq!(
        properties.get("mood"),
        Some(&Value::Text("happy".to_string()))
    );
    let refused = read.entries[1]
        .properties
        .as_ref()
        .expect_err("a text shorter than the schema's minimum");
    assert!(refused.contains("text"), "{refused}");
}

/// The fingerprint of the test store.
fn test_store() -> [u8; 32] {
    private_document_store_fingerprint(Network::Testnet, &Identifier::from(CONTRACT_ID), TYPE_NAME)
}

/// The contract is fetched on every read that reads a page, whatever the
/// pages hold for the wallet: a read whose pages open nothing still asks
/// for it, here failing for want of an answer, so a node cannot tell from
/// the requests whether an entry opened.
#[tokio::test]
async fn should_fetch_the_contract_on_every_read_whatever_opens() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let not_for_alice = seal(
        DAVE,
        &other_key(0xD0),
        &PrivateDocumentSender::Anonymous,
        &other_key(0xC0),
        &payload(json!({ "text": "for Dave" })),
        1,
    );

    let (_manager, unanswered) = wallet_with(ALICE_PHRASE, &alice, Some(contract()), None).await;
    serve_page(&unanswered, 0, vec![not_for_alice.clone()], 1).await;
    let crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
    unanswered
        .identity()
        .read_private_document_entries(
            &crypto,
            Identifier::from(CONTRACT_ID),
            TYPE_NAME,
            None,
            usize::MAX,
        )
        .await
        .expect_err("the contract fetch has no answer");

    let (_manager, answered) = wallet(ALICE_PHRASE, &alice).await;
    serve_page(&answered, 0, vec![not_for_alice], 1).await;
    let read = read_from(&answered, None, usize::MAX).await;
    assert_eq!(read.entries, vec![]);
    assert!(read.complete);
}

/// With no contract held, the read fetches it once to verify the pages
/// and reads under it.
#[tokio::test]
async fn should_read_with_no_contract_held_yet() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet_with(ALICE_PHRASE, &alice, None, Some(contract())).await;
    serve_page(
        &wallet,
        0,
        vec![to_alice(&payload(json!({ "text": "hello Alice" })), 1)],
        1,
    )
    .await;

    let read = read_from(&wallet, None, usize::MAX).await;

    assert_eq!(read.entries.len(), 1);
    assert!(read.entries[0].properties.is_ok());
    assert!(read.complete);
}

/// A key the identity registered that its identity key slot does not
/// derive, as a DashPay Connect application key, is not scanned with and
/// is listed as such; the identity's other keys still open its entries.
#[tokio::test]
async fn should_list_a_key_its_identity_key_slot_does_not_derive_as_unscanned() {
    let mut alice = identity(ALICE_PHRASE, ALICE, true);
    let application_key = other_key(0x33);
    alice.public_keys_mut().insert(
        3,
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 3,
            purpose: Purpose::DECRYPTION,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(
                PublicKey::from_secret_key(&application_key)
                    .serialize()
                    .to_vec(),
            ),
            disabled_at: None,
        }),
    );
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let hello = payload(json!({ "text": "hello Alice" }));
    let to_application_key = seal(
        ALICE,
        &application_key,
        &PrivateDocumentSender::Anonymous,
        &other_key(0xC0),
        &hello,
        2,
    );
    serve_page(&wallet, 0, vec![to_alice(&hello, 1), to_application_key], 2).await;

    let read = read_from(&wallet, None, usize::MAX).await;

    assert_eq!(read.unscanned_keys, vec![(Identifier::from(ALICE), 3)]);
    assert_eq!(read.identities, vec![Identifier::from(ALICE)]);
    assert_eq!(
        read.entries
            .iter()
            .map(|entry| (entry.position, entry.wallet_key_id))
            .collect::<Vec<_>>(),
        vec![(0, DECRYPTION_KEY_ID)]
    );
}

/// A key whose id names no hardened slot (`2^31` or above) has no path: it
/// is listed as not scanned, and the read goes on with the identity's
/// other keys, derived in one call to the provider.
#[tokio::test]
async fn should_list_a_key_whose_id_names_no_slot_as_unscanned_and_read_on() {
    let mut alice = identity(ALICE_PHRASE, ALICE, true);
    let far_key_id: KeyID = 0x8000_0001;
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
                PublicKey::from_secret_key(&other_key(0x44))
                    .serialize()
                    .to_vec(),
            ),
            disabled_at: None,
        }),
    );
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    serve_page(
        &wallet,
        0,
        vec![to_alice(&payload(json!({ "text": "hello Alice" })), 1)],
        1,
    )
    .await;
    let crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);

    let read = wallet
        .identity()
        .read_private_document_entries(
            &crypto,
            Identifier::from(CONTRACT_ID),
            TYPE_NAME,
            None,
            usize::MAX,
        )
        .await
        .expect("the store reads");

    assert_eq!(
        read.unscanned_keys,
        vec![(Identifier::from(ALICE), far_key_id)]
    );
    assert_eq!(
        read.entries
            .iter()
            .map(|entry| (entry.position, entry.wallet_key_id))
            .collect::<Vec<_>>(),
        vec![(0, DECRYPTION_KEY_ID)]
    );
    assert_eq!(
        crypto
            .public_key_batches
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "every key's public key in one call"
    );
}

/// An identity whose only key an entry can be sealed to names no slot
/// reads nothing, without asking the signer, and the key is still listed
/// as not scanned.
#[tokio::test]
async fn should_list_a_key_with_no_slot_even_when_nothing_is_read() {
    let mut alice = identity(ALICE_PHRASE, ALICE, false);
    let far_key_id: KeyID = 0x8000_0002;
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
                PublicKey::from_secret_key(&other_key(0x45))
                    .serialize()
                    .to_vec(),
            ),
            disabled_at: None,
        }),
    );
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);

    let read = wallet
        .identity()
        .read_private_document_entries(
            &crypto,
            Identifier::from(CONTRACT_ID),
            TYPE_NAME,
            None,
            usize::MAX,
        )
        .await
        .expect("nothing to read");

    assert_eq!(
        read.unscanned_keys,
        vec![(Identifier::from(ALICE), far_key_id)]
    );
    assert_eq!((read.pages_read, read.identities.len()), (0, 0));
    assert!(!read.complete);
    assert_eq!(
        crypto
            .public_key_batches
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the signer is not asked"
    );
}

/// Only the identities the read's wallet owns are read for: an identity
/// the same identity manager holds for another wallet id, at the same
/// registration index, contributes no key, scanned or unscanned.
#[tokio::test]
async fn should_read_only_for_the_identities_of_the_wallet_read() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    // Bob's identity, in the same identity manager under another wallet
    // id, at index 0 too: its keys derive from his seed, which Alice's
    // provider does not hold.
    let bob = identity(BOB_PHRASE, DAVE, true);
    {
        let iw = wallet.identity();
        let mut wm = iw.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&wallet.wallet_id())
            .expect("wallet info");
        info.identity_manager
            .add_identity(bob.clone(), 0, [0xBB; 32], &iw.persister)
            .expect("Bob's identity under another wallet id");
    }
    serve_page(
        &wallet,
        0,
        vec![to_alice(&payload(json!({ "text": "hello Alice" })), 1)],
        1,
    )
    .await;
    let crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);

    let read = wallet
        .identity()
        .read_private_document_entries(
            &crypto,
            Identifier::from(CONTRACT_ID),
            TYPE_NAME,
            None,
            usize::MAX,
        )
        .await
        .expect("the store reads");

    assert_eq!(read.identities, vec![Identifier::from(ALICE)]);
    assert_eq!(read.unscanned_keys, vec![], "Bob's keys are not collected");
    assert_eq!(read.entries.len(), 1);
}

/// Another operation gives the provider a newer contract while the read's
/// refresh runs: the read decodes under the contract the provider then
/// holds, the one the pages are verified against, not the one it fetched.
#[tokio::test]
async fn should_decode_with_the_contract_the_provider_holds_after_the_refresh() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let newest = contract_at(3);
    let (_manager, wallet) = wallet_on_provider(
        ALICE_PHRASE,
        &alice,
        HeldContract {
            held: Mutex::new(Some(Arc::new(contract()))),
            promoted: Some(Arc::new(newest.clone())),
        },
        Some(contract_at(2)),
    )
    .await;
    serve_page(
        &wallet,
        0,
        vec![to_alice(
            &payload_under(&newest, json!({ "text": "hello Alice", "tag": "new" })),
            1,
        )],
        1,
    )
    .await;

    let read = read_from(&wallet, None, usize::MAX).await;

    let properties = read.entries[0]
        .properties
        .as_ref()
        .expect("read under the contract the provider holds");
    assert_eq!(properties.get("tag"), Some(&Value::Text("new".to_string())));
}

/// A cursor read with one key, continued after the wallet's identity gains
/// another key an entry on the pages read is sealed to: the read starts
/// over and finds the entry the first read could not open.
#[tokio::test]
async fn should_restart_a_returned_cursor_once_the_wallet_derives_another_key() {
    let mut alice = identity(ALICE_PHRASE, ALICE, true);
    let encryption_key = alice
        .public_keys_mut()
        .remove(&ENCRYPTION_KEY_ID)
        .expect("the encryption key");
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let hello = payload(json!({ "text": "hello Alice" }));
    let to_encryption_key = seal(
        ALICE,
        &identity_secret_key(ALICE_PHRASE, ENCRYPTION_KEY_ID),
        &PrivateDocumentSender::Anonymous,
        &other_key(0xC0),
        &hello,
        2,
    );
    serve_page(&wallet, 0, vec![to_alice(&hello, 1), to_encryption_key], 2).await;

    let first = read_from(&wallet, None, usize::MAX).await;
    assert_eq!(
        first
            .entries
            .iter()
            .map(|entry| entry.position)
            .collect::<Vec<_>>(),
        vec![0]
    );
    assert!(first.complete);

    // The identity registers its encryption key, which the wallet derives.
    {
        let iw = wallet.identity();
        let mut wm = iw.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet.wallet_id())
            .expect("wallet info")
            .identity_manager
            .managed_identity_mut(&Identifier::from(ALICE))
            .expect("Alice")
            .identity
            .public_keys_mut()
            .insert(ENCRYPTION_KEY_ID, encryption_key);
    }

    let again = read_from(&wallet, Some(first.cursor), usize::MAX).await;

    assert!(again.restarted);
    assert_ne!(again.cursor.key_set, first.cursor.key_set);
    assert!(again
        .entries
        .iter()
        .any(|entry| entry.position == 1 && entry.wallet_key_id == ENCRYPTION_KEY_ID));
}

/// A cursor of another store is refused: its position and size describe
/// that store, not this one.
#[tokio::test]
async fn should_refuse_a_cursor_of_another_store() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);
    let of_another_store = PrivateDocumentCursor {
        position: 3,
        proved_total_count: Some(3),
        key_set: [0; 32],
        store: private_document_store_fingerprint(
            Network::Testnet,
            &Identifier::from(CONTRACT_ID),
            "other",
        ),
    };

    let error = wallet
        .identity()
        .read_private_document_entries(
            &crypto,
            Identifier::from(CONTRACT_ID),
            TYPE_NAME,
            Some(of_another_store),
            usize::MAX,
        )
        .await
        .expect_err("another store's cursor");
    assert!(
        matches!(error, PlatformWalletError::InvalidParameter(_)),
        "{error:?}"
    );
}

/// An entry that opens under the wallet's key but names another identity
/// is listed as refused, not as received.
#[tokio::test]
async fn should_list_an_entry_replayed_to_the_wallet_s_key_as_refused() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let replayed = seal(
        DAVE,
        &identity_secret_key(ALICE_PHRASE, DECRYPTION_KEY_ID),
        &PrivateDocumentSender::Anonymous,
        &other_key(0xC0),
        &payload(json!({ "text": "for Dave" })),
        1,
    );
    serve_page(&wallet, 0, vec![replayed], 1).await;
    let crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);

    let read = wallet
        .identity()
        .read_private_document_entries(
            &crypto,
            Identifier::from(CONTRACT_ID),
            TYPE_NAME,
            None,
            usize::MAX,
        )
        .await
        .expect("the store reads");

    assert_eq!(read.entries, vec![]);
    assert_eq!(
        read.rejected,
        vec![RejectedPrivateDocumentEntry {
            position: 0,
            block_height: 10,
            error: PrivateDocumentEnvelopeError::WrongRecipient,
        }]
    );
    assert!(read.complete);
}

/// A provider resolving another seed is refused before any page is read:
/// its keys would open nothing, and the store would read as empty.
#[tokio::test]
async fn should_refuse_a_read_with_another_wallet_s_seed() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let crypto = SeedCryptoProvider::from_seed(seed(BOB_PHRASE), Network::Testnet);

    // No page is served: a read that reached the store would fail on the
    // mock instead.
    let error = wallet
        .identity()
        .read_private_document_entries(
            &crypto,
            Identifier::from(CONTRACT_ID),
            TYPE_NAME,
            None,
            usize::MAX,
        )
        .await
        .expect_err("another seed");
    assert!(
        matches!(error, PlatformWalletError::SeedMismatch { .. }),
        "{error:?}"
    );
}

/// A wallet whose identities hold no key an entry can be sealed to reads
/// nothing, says it read for no identity, and hands back the cursor it was
/// given, its size unchanged and nothing complete.
#[tokio::test]
async fn should_read_nothing_for_a_wallet_with_no_key_to_open_entries() {
    let alice = identity(ALICE_PHRASE, ALICE, false);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let cursor = PrivateDocumentCursor {
        position: 5,
        proved_total_count: Some(9),
        key_set: PrivateDocumentKeyPaths::default().fingerprint(),
        store: test_store(),
    };

    let read = read_from(&wallet, Some(cursor), usize::MAX).await;

    assert_eq!(
        read,
        PrivateDocumentRead {
            cursor,
            ..Default::default()
        }
    );

    // Never read, the store's size is unknown.
    let read = read_from(&wallet, None, usize::MAX).await;
    assert_eq!(read.cursor.proved_total_count, None);
    assert_eq!(read.pages_read, 0);
    assert!(!read.complete);
}

/// A type that is not private has no store: the read is refused.
#[tokio::test]
async fn should_refuse_to_read_a_type_that_is_not_private() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let (_manager, wallet) = wallet(ALICE_PHRASE, &alice).await;
    let crypto = SeedCryptoProvider::from_seed(seed(ALICE_PHRASE), Network::Testnet);

    let error = wallet
        .identity()
        .read_private_document_entries(
            &crypto,
            Identifier::from(CONTRACT_ID),
            "note",
            None,
            usize::MAX,
        )
        .await
        .expect_err("a public type");
    assert!(
        error.to_string().contains("declares no private type"),
        "{error}"
    );
}

/// The paths an identity scans with: every decryption and encryption key
/// as a recipient key, each encryption key as a sender's, and no other.
#[test]
fn should_scan_with_an_identity_s_decryption_and_encryption_keys() {
    let alice = identity(ALICE_PHRASE, ALICE, true);
    let mut paths = PrivateDocumentKeyPaths::default();
    assert!(
        paths
            .add_identity(Network::Testnet, 0, &alice)
            .expect("the paths")
            .added
    );
    let path = |key_id| {
        identity_auth_derivation_path_for_type(
            Network::Testnet,
            KeyDerivationType::ECDSA,
            0,
            key_id,
        )
        .expect("the path")
    };
    assert_eq!(
        paths,
        PrivateDocumentKeyPaths {
            recipients: vec![(
                Identifier::from(ALICE),
                vec![
                    (ENCRYPTION_KEY_ID, path(ENCRYPTION_KEY_ID)),
                    (DECRYPTION_KEY_ID, path(DECRYPTION_KEY_ID)),
                ]
            )],
            senders: vec![(
                Identifier::from(ALICE),
                ENCRYPTION_KEY_ID,
                path(ENCRYPTION_KEY_ID)
            )],
        }
    );

    let mut none = PrivateDocumentKeyPaths::default();
    assert_eq!(
        none.add_identity(Network::Testnet, 0, &identity(ALICE_PHRASE, ALICE, false))
            .expect("no path"),
        AddedIdentity::default()
    );
    assert_eq!(none, PrivateDocumentKeyPaths::default());
    // Another key set, another fingerprint: a cursor read with one is
    // read again from the start with the other.
    assert_ne!(paths.fingerprint(), none.fingerprint());
    // An identity index that names no slot is the wallet's record, not a
    // key to leave out: it fails, whatever its key ids.
    let mut invalid_index = PrivateDocumentKeyPaths::default();
    invalid_index
        .add_identity(Network::Testnet, 0x8000_0000, &alice)
        .expect_err("an identity index with no hardened slot");
    assert_eq!(invalid_index, PrivateDocumentKeyPaths::default());
}
