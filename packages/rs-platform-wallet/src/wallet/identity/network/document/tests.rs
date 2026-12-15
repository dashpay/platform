use super::super::decision_proposal::tests::proposals_sdk;
use super::super::signing_key::tests::{
    assert_sent_once_with_the_next_key, available, lock_checking_signer, wallet_with_signing_keys,
    wallet_with_signing_keys_on, MismatchedStoredKeys,
};
use super::*;
use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
use crate::wallet::persister::NoPlatformPersistence;
use crate::PlatformWallet;
use dash_sdk::query_types::IdentityContractNonceFetcher;
use dpp::data_contract::factory::DataContractFactory;
use dpp::document::DocumentV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::Identity;
use dpp::platform_value::platform_value;
use dpp::version::PlatformVersion;

/// The owner identity `wallet_with_signing_keys` holds: CRITICAL
/// AUTHENTICATION ECDSA_SECP256K1 keys 1 and 2.
fn owner() -> Identifier {
    Identifier::default()
}

/// A contract whose `note` type requires `requirement` to sign.
fn contract_requiring(requirement: SecurityLevel) -> DataContract {
    DataContractFactory::new(PlatformVersion::latest().protocol_version)
        .unwrap()
        .create_with_value_config(
            Identifier::from([1; 32]),
            1,
            platform_value!({
                "note": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "transferable": 1,
                    "tradeMode": 1,
                    "signatureSecurityLevelRequirement": requirement as u8,
                    "properties": {"message": {"type": "string", "maxLength": 64, "position": 0}},
                    "additionalProperties": false
                }
            }),
            None,
            None,
        )
        .unwrap()
        .data_contract_owned()
}

/// The scope of a write to existing documents of `document_type`.
fn type_scope(document_type: &DocumentType) -> SigningScope<'_> {
    SigningScope::DocumentType {
        contract_id: document_type.data_contract_id(),
        document_type_name: document_type.name(),
    }
}

/// The scope of a create of a `document_type` document.
fn create_scope(document_type: &DocumentType) -> SigningScope<'_> {
    SigningScope::DocumentCreate {
        document_type: document_type.as_ref(),
    }
}

/// The `note` type of [`contract_requiring`] `requirement`.
fn note_type(requirement: SecurityLevel) -> DocumentType {
    contract_requiring(requirement)
        .document_type_cloned_for_name("note")
        .unwrap()
}

fn assert_signer_key_unavailable(error: PlatformWalletError) {
    assert!(
        matches!(error, PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(ref message)))
            if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)),
        "{error:?}"
    );
}

/// An AUTHENTICATION key `id` at `level` of `key_type`, unbound and
/// without limits.
fn auth_key(id: u32, level: SecurityLevel, key_type: KeyType) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id,
        purpose: Purpose::AUTHENTICATION,
        security_level: level,
        key_type,
        data: vec![id as u8; key_type.default_size()].into(),
        ..Default::default()
    }
    .into()
}

/// Add an identity `identity_id` holding `keys` to `wallet` at
/// registration index `index` (the owner sits at 0).
async fn hold_identity(
    wallet: &PlatformWallet,
    identity_id: Identifier,
    index: u32,
    keys: Vec<IdentityPublicKey>,
) {
    let identity: Identity = IdentityV0 {
        id: identity_id,
        public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
        balance: 0,
        revision: 0,
    }
    .into();
    let mut wm = wallet.identity().wallet_manager.write().await;
    wm.get_wallet_info_mut(&wallet.wallet_id())
        .unwrap()
        .identity_manager
        .add_identity(
            identity,
            index,
            wallet.wallet_id(),
            &wallet.identity().persister,
        )
        .unwrap();
}

/// The key [`IdentityWallet::select_document_signing_key`] picks for
/// `identity_id` and a `note` of a HIGH contract, with a signer that
/// holds every key.
async fn automatic_key(wallet: &PlatformWallet, identity_id: Identifier) -> u32 {
    let note = note_type(SecurityLevel::HIGH);
    wallet
        .identity()
        .select_document_signing_key(&identity_id, &note, type_scope(&note), &KeyFilter(|_| true))
        .await
        .unwrap()
        .id()
}

/// A lower-id key that cannot sign this contract's `note` (bound to
/// another contract, or past its expiry) never shadows a usable later
/// key, even though the signer holds it: every retry would pick it
/// again and be refused.
#[tokio::test]
async fn should_skip_an_earlier_key_bound_elsewhere_or_expired() {
    let wallet = wallet_with_signing_keys().await;
    let identity_id = Identifier::from([0x31; 32]);
    let mut bound_elsewhere = auth_key(1, SecurityLevel::CRITICAL, KeyType::ECDSA_SECP256K1);
    if let IdentityPublicKey::V0(key) = &mut bound_elsewhere {
        key.contract_bounds = Some(ContractBounds::SingleContract {
            id: Identifier::from([0x0E; 32]),
        });
    }
    hold_identity(
        &wallet,
        identity_id,
        1,
        vec![
            bound_elsewhere,
            auth_key(2, SecurityLevel::CRITICAL, KeyType::ECDSA_SECP256K1)
                .with_limits(None, Some(1)),
            // Limited too, but unexpired: it sits in the same tier as the
            // expired key 2, so only the expiry check puts it first.
            auth_key(3, SecurityLevel::CRITICAL, KeyType::ECDSA_SECP256K1)
                .with_limits(None, Some(u64::MAX)),
        ],
    )
    .await;
    assert_eq!(automatic_key(&wallet, identity_id).await, 3);
}

/// An ECDSA_HASH160 AUTHENTICATION key signs a document batch as well
/// as an ECDSA_SECP256K1 one, so an identity whose only qualifying key
/// is a HASH160 key is not refused.
#[tokio::test]
async fn should_select_an_ecdsa_hash160_authentication_key() {
    let wallet = wallet_with_signing_keys().await;
    let identity_id = Identifier::from([0x32; 32]);
    hold_identity(
        &wallet,
        identity_id,
        1,
        vec![
            auth_key(0, SecurityLevel::MASTER, KeyType::ECDSA_SECP256K1),
            auth_key(1, SecurityLevel::HIGH, KeyType::ECDSA_HASH160),
        ],
    )
    .await;
    assert_eq!(automatic_key(&wallet, identity_id).await, 1);
}

/// ECDSA_HASH160 is a strict fallback: among limited keys, a later
/// SECP256K1 key is still taken over an earlier HASH160 key.
#[tokio::test]
async fn should_prefer_a_later_secp256k1_key_over_an_earlier_hash160_key() {
    let wallet = wallet_with_signing_keys().await;
    let identity_id = Identifier::from([0x33; 32]);
    hold_identity(
        &wallet,
        identity_id,
        1,
        vec![
            auth_key(1, SecurityLevel::HIGH, KeyType::ECDSA_HASH160).with_limits(Some(1_000), None),
            auth_key(2, SecurityLevel::HIGH, KeyType::ECDSA_SECP256K1)
                .with_limits(Some(1_000), None),
        ],
    )
    .await;
    assert_eq!(automatic_key(&wallet, identity_id).await, 2);
}

/// An unlimited HASH160 key is taken before a limited SECP256K1 key,
/// whose budget may already be spent: the tier decides before the type.
#[tokio::test]
async fn should_prefer_an_unlimited_hash160_key_over_a_limited_secp256k1_key() {
    let wallet = wallet_with_signing_keys().await;
    let identity_id = Identifier::from([0x35; 32]);
    hold_identity(
        &wallet,
        identity_id,
        1,
        vec![
            auth_key(1, SecurityLevel::HIGH, KeyType::ECDSA_SECP256K1)
                .with_limits(Some(1_000), None),
            auth_key(2, SecurityLevel::HIGH, KeyType::ECDSA_HASH160),
        ],
    )
    .await;
    assert_eq!(automatic_key(&wallet, identity_id).await, 2);
}

/// A SECP256K1 key the signer cannot use does not block the fallback:
/// an eligible HASH160 key the signer holds signs.
#[tokio::test]
async fn should_fall_back_to_a_hash160_key_past_an_unavailable_secp256k1_key() {
    let wallet = wallet_with_signing_keys().await;
    let identity_id = Identifier::from([0x34; 32]);
    hold_identity(
        &wallet,
        identity_id,
        1,
        vec![
            auth_key(1, SecurityLevel::HIGH, KeyType::ECDSA_SECP256K1),
            auth_key(2, SecurityLevel::HIGH, KeyType::ECDSA_HASH160),
        ],
    )
    .await;
    let note = note_type(SecurityLevel::HIGH);
    let key = wallet
        .identity()
        .select_document_signing_key(&identity_id, &note, type_scope(&note), &available(&[2]))
        .await
        .unwrap();
    assert_eq!(key.id(), 2);
}

/// A create is signed with a key whose contract bounds cover the type it
/// creates and every type that create may consume, as Platform checks: a
/// lower-id key bound to the created type alone is skipped for a later
/// key bound to the whole contract, and with only the narrowly bound
/// key the create is refused. A replace of the same type, which consumes
/// nothing, may use the narrowly bound key.
#[tokio::test]
async fn should_sign_a_create_with_a_key_covering_every_type_it_consumes() {
    let contract = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::DPNS,
        PlatformVersion::latest(),
    )
    .expect("bundled DPNS contract");
    let tombstone = contract
        .document_type_borrowed_for_name("tombstone")
        .expect("the tombstone type");
    assert!(
        !tombstone
            .as_ref()
            .consumable_document_type_names()
            .is_empty(),
        "the fixture needs a type whose create consumes another type"
    );
    let bound = |id, bounds| {
        let mut key = auth_key(id, SecurityLevel::CRITICAL, KeyType::ECDSA_SECP256K1);
        if let IdentityPublicKey::V0(key) = &mut key {
            key.contract_bounds = Some(bounds);
        }
        key
    };
    let tombstone_only = || {
        bound(
            1,
            ContractBounds::SingleContractDocumentType {
                id: contract.id(),
                document_type_name: "tombstone".to_string(),
            },
        )
    };
    let wallet = wallet_with_signing_keys().await;
    let creator = Identifier::from([0x35; 32]);
    hold_identity(
        &wallet,
        creator,
        1,
        vec![
            tombstone_only(),
            bound(2, ContractBounds::SingleContract { id: contract.id() }),
        ],
    )
    .await;
    let signer = KeyFilter(|_| true);
    let create = wallet
        .identity()
        .select_document_signing_key(&creator, tombstone, create_scope(tombstone), &signer)
        .await
        .unwrap();
    assert_eq!(create.id(), 2);
    let replace = wallet
        .identity()
        .select_document_signing_key(&creator, tombstone, type_scope(tombstone), &signer)
        .await
        .unwrap();
    assert_eq!(replace.id(), 1);

    let narrow = Identifier::from([0x36; 32]);
    hold_identity(&wallet, narrow, 2, vec![tombstone_only()]).await;
    let error = wallet
        .identity()
        .select_document_signing_key(&narrow, tombstone, create_scope(tombstone), &signer)
        .await
        .unwrap_err();
    assert!(
        matches!(error, PlatformWalletError::NoUsableSigningKey { .. }),
        "{error:?}"
    );
}

/// Records the keys it is asked to sign with, signing with a fixed
/// signature.
#[derive(Debug, Default)]
struct RecordingSigner(std::sync::Mutex<Vec<IdentityPublicKey>>);

#[async_trait]
impl Signer<IdentityPublicKey> for RecordingSigner {
    async fn sign(&self, key: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.0.lock().unwrap().push(key.clone());
        Ok(BinaryData::new(vec![7; 65]))
    }

    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Err(ProtocolError::Generic(
            "a document transition has no witness".to_string(),
        ))
    }

    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

/// The seller [`listed_note`] belongs to; not an identity of the wallet.
const SELLER: [u8; 32] = [0x52; 32];
const NOTE_ID: [u8; 32] = [0x4E; 32];

/// A `note` of [`contract_requiring`] as Platform stores it, owned by
/// [`SELLER`].
fn listed_note() -> Document {
    DocumentV0 {
        id: Identifier::from(NOTE_ID),
        owner_id: Identifier::from(SELLER),
        properties: BTreeMap::from([("message".to_string(), Value::Text("hi".to_string()))]),
        revision: Some(1),
        ..Default::default()
    }
    .into()
}

/// A wallet on a mock SDK that answers the read of `contract` and of
/// [`listed_note`], and of `nonce_reader`'s contract nonce when given.
/// It answers no broadcast.
async fn trading_wallet(
    contract: &DataContract,
    nonce_reader: Option<Identifier>,
) -> Arc<PlatformWallet> {
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.clone()))
        .await
        .expect("expects the contract read");
    let query = DocumentQuery::new(Arc::new(contract.clone()), "note")
        .expect("the note type")
        .with_document_id(&Identifier::from(NOTE_ID));
    sdk.mock()
        .expect_fetch(query, Some(listed_note()))
        .await
        .expect("expects the document read");
    if let Some(reader) = nonce_reader {
        sdk.mock()
            .expect_fetch(
                (reader, contract.id()),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .expect("expects the nonce read");
    }
    wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await
}

/// A purchase is signed by the buyer, not by the document's owner: the
/// buyer's contract nonce is read and the buyer's own key signs. The
/// seller is not even an identity of the wallet. The mock answers no
/// broadcast, so the purchase fails after signing.
#[tokio::test]
async fn should_sign_a_purchase_with_the_buyers_key() {
    let contract = contract_requiring(SecurityLevel::HIGH);
    let wallet = trading_wallet(&contract, Some(owner())).await;
    let signer = RecordingSigner::default();

    let error = wallet
        .identity()
        .purchase_document_with_signer(
            &owner(),
            &contract.id(),
            "note",
            &Identifier::from(NOTE_ID),
            1_000,
            &signer,
        )
        .await
        .expect_err("the mock answers no broadcast");
    assert!(
        matches!(error, PlatformWalletError::InvalidIdentityData(ref message)
            if message.starts_with("Failed to purchase document")
                && message.contains("BroadcastStateTransitionRequest")),
        "{error:?}"
    );

    let buyer_key = auth_key(1, SecurityLevel::CRITICAL, KeyType::ECDSA_SECP256K1);
    assert_eq!(*signer.0.lock().unwrap(), vec![buyer_key]);
}

/// [`listed_note`] as the wallet's own identity holds it.
fn own_note() -> Document {
    let mut note = listed_note();
    note.set_owner_id(owner());
    note
}

/// A wallet on a mock SDK that answers the read of `contract`, of `stored` under
/// [`NOTE_ID`] when given, and of the owner's nonce for the contract. It answers no
/// broadcast.
async fn wallet_reading(
    contract: &DataContract,
    document_type_name: &str,
    stored: Option<Document>,
) -> Arc<PlatformWallet> {
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.clone()))
        .await
        .expect("expects the contract read");
    if let Some(stored) = stored {
        let query = DocumentQuery::new(Arc::new(contract.clone()), document_type_name)
            .expect("the document type")
            .with_document_id(&Identifier::from(NOTE_ID));
        sdk.mock()
            .expect_fetch(query, Some(stored))
            .await
            .expect("expects the document read");
    }
    sdk.mock()
        .expect_fetch(
            (owner(), contract.id()),
            Some(IdentityContractNonceFetcher(3)),
        )
        .await
        .expect("expects the nonce read");
    wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await
}

/// Every document write that chooses its key passes over a key whose stored private
/// key is not the key's and signs with the next one. Nothing is sent with the first
/// key, and one state transition is sent with the second: see
/// [`assert_sent_once_with_the_next_key`].
#[tokio::test]
async fn should_send_each_document_write_once_signed_with_the_next_key() {
    let contract = contract_requiring(SecurityLevel::HIGH);
    let contract_id = contract.id();
    let note_id = Identifier::from(NOTE_ID);
    let other = Identifier::from([0x77; 32]);

    macro_rules! assert_next_key_signs {
        ($name:literal, $stored:expr, |$wallet:ident, $signer:ident| $operation:expr) => {{
            let wallet = wallet_reading(&contract, "note", $stored).await;
            let $wallet = wallet.identity();
            let signer = MismatchedStoredKeys::new(&[1]);
            let $signer = &signer;
            let error = $operation
                .await
                .map(drop)
                .expect_err(concat!($name, ": the mock answers no broadcast"));
            assert_sent_once_with_the_next_key(&signer, &[1], 2, &($name, error));
        }};
    }

    assert_next_key_signs!("create", None, |wallet, signer| wallet
        .create_document_with_signer(
            &owner(),
            &contract_id,
            "note",
            r#"{"message":"hi"}"#,
            None,
            signer
        ));
    assert_next_key_signs!("replace", Some(own_note()), |wallet, signer| wallet
        .replace_document_with_signer(
            &owner(),
            &contract_id,
            "note",
            &note_id,
            r#"{"message":"hello"}"#,
            signer
        ));
    assert_next_key_signs!("delete", None, |wallet, signer| wallet
        .delete_document_with_signer(&owner(), &contract_id, "note", &note_id, signer));
    assert_next_key_signs!("transfer", Some(own_note()), |wallet, signer| wallet
        .transfer_document_with_signer(
            &owner(),
            &contract_id,
            "note",
            &note_id,
            &other,
            signer
        ));
    assert_next_key_signs!("set price", Some(own_note()), |wallet, signer| wallet
        .set_document_price_with_signer(
            &owner(),
            &contract_id,
            "note",
            &note_id,
            1_000,
            signer
        ));
    assert_next_key_signs!("purchase", Some(listed_note()), |wallet, signer| wallet
        .purchase_document_with_signer(
            &owner(),
            &contract_id,
            "note",
            &note_id,
            1_000,
            signer
        ));
}

/// A delete by values, the delete of an `indexOnly` document, passes over a key whose
/// stored private key is not the key's and is sent once, signed with the next key.
#[tokio::test]
async fn should_send_a_delete_by_values_once_signed_with_the_next_key() {
    let contract = dpp::tests::json_document::json_document_to_contract(
        "../rs-drive/tests/supporting_files/contract/yappr-likes/yappr-likes-contract.json",
        true,
        PlatformVersion::latest(),
    )
    .expect("the likes contract");
    let wallet = wallet_reading(&contract, "like", None).await;
    let signer = MismatchedStoredKeys::new(&[1]);
    let post = bs58::encode([0xe3; 32]).into_string();

    let error = wallet
        .identity()
        .delete_document_by_values_with_signer(
            &owner(),
            &contract.id(),
            "like",
            &Identifier::from(NOTE_ID),
            &format!(r#"{{"hashtag":"dash","postId":"{post}"}}"#),
            &signer,
        )
        .await
        .expect_err("the mock answers no broadcast");
    assert_sent_once_with_the_next_key(&signer, &[1], 2, &error);
}

/// On a type without permissions a replace, transfer or price update of a
/// document another identity owns is refused before any nonce is read or
/// anything is signed: sent, it would only be a paid refusal. The refusal is
/// the SDK's shared signer resolution, which the wallet asks instead of
/// deciding the rule itself.
#[tokio::test]
async fn should_refuse_to_write_a_document_another_identity_owns_without_permissions() {
    let contract = contract_requiring(SecurityLevel::HIGH);
    let note_id = Identifier::from(NOTE_ID);

    macro_rules! assert_refused_unsigned {
        ($name:literal, |$wallet:ident, $signer:ident| $operation:expr) => {{
            // The mock answers no nonce read: one would fail with the mock's error
            let wallet = trading_wallet(&contract, None).await;
            let $wallet = wallet.identity();
            let signer = RecordingSigner::default();
            let $signer = &signer;
            let error = $operation
                .await
                .map(drop)
                .expect_err(concat!($name, ": refused"));
            assert!(
                matches!(error, PlatformWalletError::InvalidParameter(ref message)
                    if message.contains("is owned by")
                        && message.contains("without permissions")),
                "{}: {error:?}",
                $name
            );
            assert!(signer.0.lock().unwrap().is_empty(), $name);
        }};
    }

    assert_refused_unsigned!("replace", |wallet, signer| wallet
        .replace_document_with_signer(
            &owner(),
            &contract.id(),
            "note",
            &note_id,
            r#"{"message":"hello"}"#,
            signer
        ));
    assert_refused_unsigned!("transfer", |wallet, signer| wallet
        .transfer_document_with_signer(
            &owner(),
            &contract.id(),
            "note",
            &note_id,
            &Identifier::from([0x77; 32]),
            signer
        ));
    assert_refused_unsigned!("set price", |wallet, signer| wallet
        .set_document_price_with_signer(
            &owner(),
            &contract.id(),
            "note",
            &note_id,
            1_000,
            signer
        ));
}

/// A contract whose `note` type anyone may replace, transfer and reprice (protocol
/// version 16 permissions), so an identity other than the owner may sign those writes.
fn contract_granting_others() -> DataContract {
    DataContractFactory::new(PlatformVersion::latest().protocol_version)
        .unwrap()
        .create_with_value_config(
            Identifier::from([1; 32]),
            1,
            platform_value!({
                "note": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "transferable": 1,
                    "tradeMode": 1,
                    "signatureSecurityLevelRequirement": SecurityLevel::HIGH as u8,
                    "properties": {"message": {"type": "string", "maxLength": 64, "position": 0}},
                    "additionalProperties": false,
                    "permissions": {
                        "anyoneCreates": {
                            "roles": "$authenticated", "actions": ["create"], "fields": ["*"]
                        },
                        "anyoneManages": {
                            "roles": "$authenticated",
                            "actions": ["replace"],
                            "fields": ["*"]
                        },
                        "anyoneMoves": {
                            "roles": "$authenticated",
                            "actions": ["transfer", "update_price"]
                        }
                    }
                }
            }),
            None,
            None,
        )
        .unwrap()
        .data_contract_owned()
}

/// On a type with permissions the rules, which Platform judges, decide who may replace,
/// transfer or reprice a document: a write of a document another identity owns is signed
/// with the wallet identity's own key and contract nonce and sent, not refused before.
#[tokio::test]
async fn should_sign_a_write_of_another_identitys_document_where_permissions_decide() {
    let contract = contract_granting_others();
    let note_id = Identifier::from(NOTE_ID);
    let wallet_key = auth_key(1, SecurityLevel::CRITICAL, KeyType::ECDSA_SECP256K1);

    macro_rules! assert_signed_as_the_wallet_identity {
        ($name:literal, |$wallet:ident, $signer:ident| $operation:expr) => {{
            // The mock answers the wallet identity's nonce, and only that one
            let wallet = trading_wallet(&contract, Some(owner())).await;
            let $wallet = wallet.identity();
            let signer = RecordingSigner::default();
            let $signer = &signer;
            let error = $operation
                .await
                .map(drop)
                .expect_err(concat!($name, ": the mock answers no broadcast"));
            assert!(
                format!("{error:?}").contains("BroadcastStateTransitionRequest"),
                "{}: {error:?}",
                $name
            );
            assert_eq!(*signer.0.lock().unwrap(), vec![wallet_key.clone()], $name);
        }};
    }

    assert_signed_as_the_wallet_identity!("replace", |wallet, signer| wallet
        .replace_document_with_signer(
            &owner(),
            &contract.id(),
            "note",
            &note_id,
            r#"{"message":"hello"}"#,
            signer
        ));
    assert_signed_as_the_wallet_identity!("transfer", |wallet, signer| wallet
        .transfer_document_with_signer(
            &owner(),
            &contract.id(),
            "note",
            &note_id,
            &Identifier::from([0x77; 32]),
            signer
        ));
    assert_signed_as_the_wallet_identity!("set price", |wallet, signer| wallet
        .set_document_price_with_signer(&owner(), &contract.id(), "note", &note_id, 1_000, signer));
}

/// No document write names a key: the wallet signs with the first
/// owner key the signer can sign with, so a wallet-derived identity (no
/// key stored per public key) is not refused for want of a key Swift or
/// Kotlin could see.
#[tokio::test]
async fn should_select_the_document_key_the_signer_can_sign_with() {
    let wallet = wallet_with_signing_keys().await;
    let select = |ids: &'static [u32]| {
        let wallet = Arc::clone(&wallet);
        async move {
            let note = note_type(SecurityLevel::HIGH);
            wallet
                .identity()
                .select_document_signing_key(&owner(), &note, type_scope(&note), &available(ids))
                .await
                .map(|key| key.id())
        }
    };
    assert_eq!(select(&[2]).await.unwrap(), 2);
    assert_eq!(select(&[1, 2]).await.unwrap(), 1);
}

/// A signer that can sign with none of the owner's eligible keys keeps
/// the structured key-unavailable failure (FFI code 31), and is asked
/// with the wallet manager lock released.
#[tokio::test]
async fn should_refuse_a_document_operation_when_the_signer_holds_no_eligible_key() {
    let wallet = wallet_with_signing_keys().await;
    let note = note_type(SecurityLevel::HIGH);
    let signer = lock_checking_signer(wallet.identity());
    let error = wallet
        .identity()
        .select_document_signing_key(&owner(), &note, type_scope(&note), &signer)
        .await
        .unwrap_err();
    assert_signer_key_unavailable(error);

    let stranger = Identifier::from([5; 32]);
    let error = wallet
        .identity()
        .select_document_signing_key(&stranger, &note, type_scope(&note), &available(&[1]))
        .await
        .unwrap_err();
    assert!(
        matches!(error, PlatformWalletError::IdentityNotFound(id) if id == stranger),
        "{error:?}"
    );
}

/// The document type's security requirement bounds the selection: a
/// HIGH key the signer holds signs a HIGH type but never a CRITICAL one.
#[tokio::test]
async fn should_skip_document_keys_below_the_type_requirement() {
    let wallet = wallet_with_signing_keys().await;
    {
        let mut wm = wallet.identity().wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .identity_mut(&owner())
            .unwrap()
            .identity
            .add_public_key(
                IdentityPublicKeyV0 {
                    id: 0,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::HIGH,
                    key_type: KeyType::ECDSA_SECP256K1,
                    data: vec![9; 33].into(),
                    ..Default::default()
                }
                .into(),
            );
    }
    let select = |requirement, ids: &'static [u32]| {
        let wallet = Arc::clone(&wallet);
        async move {
            let note = note_type(requirement);
            wallet
                .identity()
                .select_document_signing_key(&owner(), &note, type_scope(&note), &available(ids))
                .await
                .map(|key| key.id())
        }
    };
    assert_eq!(select(SecurityLevel::HIGH, &[0, 2]).await.unwrap(), 0);
    assert_eq!(select(SecurityLevel::CRITICAL, &[0, 2]).await.unwrap(), 2);
    assert_signer_key_unavailable(select(SecurityLevel::CRITICAL, &[0]).await.unwrap_err());
}

/// The explicit key's check runs before anything is built: its consensus refusal (here a
/// disabled key, refused without asking the signer) is `NotSent` and keeps its typed error.
#[tokio::test]
async fn should_refuse_a_disabled_explicit_document_key_as_not_sent() {
    use super::super::signing_key::tests::{identity, wallet_with_identity};
    use crate::PaymentDelivery;
    use dpp::consensus::signature::{PublicKeyIsDisabledError, SignatureError};
    use dpp::consensus::ConsensusError;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::KeyType;

    let mut holder = identity(
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
    );
    holder
        .public_keys_mut()
        .get_mut(&1)
        .unwrap()
        .set_disabled_at(1);
    let wallet = wallet_with_identity(holder).await;
    let error = wallet
        .identity()
        .resolve_authentication_signing_key(
            &owner(),
            1,
            &super::super::dashpay_contract().unwrap(),
            "contactRequest",
            &KeyFilter(|_: &IdentityPublicKey| panic!("must not query the signer")),
        )
        .await
        .unwrap_err();
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error:?}"
    );
    let expected = ConsensusError::from(SignatureError::PublicKeyIsDisabledError(
        PublicKeyIsDisabledError::new(1),
    ));
    assert!(
        matches!(error.dispatched_source(), PlatformWalletError::Sdk(source)
            if source.consensus_error() == Some(&expected)),
        "{error:?}"
    );
}

/// An explicit key id the identity does not hold is refused before anything is built:
/// `NotSent`, keeping the lookup error.
#[tokio::test]
async fn should_refuse_an_explicit_document_key_missing_from_the_identity_as_not_sent() {
    use super::super::signing_key::tests::{identity, wallet_with_identity};
    use crate::PaymentDelivery;
    use dpp::identity::KeyType;

    let wallet = wallet_with_identity(identity(
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
    ))
    .await;
    let error = wallet
        .identity()
        .resolve_authentication_signing_key(
            &owner(),
            99,
            &super::super::dashpay_contract().unwrap(),
            "contactRequest",
            &KeyFilter(|_: &IdentityPublicKey| panic!("must not query the signer")),
        )
        .await
        .unwrap_err();
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error:?}"
    );
    assert!(
        matches!(error.dispatched_source(), PlatformWalletError::InvalidIdentityData(message)
            if message.contains("Signing key 99 not found")),
        "{error:?}"
    );
}

/// An erase naming a document type its contract lacks is refused at the contract lookup,
/// before any key is resolved or anything signed: `NotSent`, keeping the lookup error.
#[tokio::test]
async fn should_refuse_an_erase_of_a_document_type_the_contract_lacks_as_not_sent() {
    use crate::PaymentDelivery;

    let contract = contract_requiring(SecurityLevel::HIGH);
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.clone()))
        .await
        .expect("expects the contract read");
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let signer = RecordingSigner::default();

    let error = wallet
        .identity()
        .erase_document_with_signer(
            &owner(),
            &contract.id(),
            "missing",
            &Identifier::from(NOTE_ID),
            1,
            &signer,
        )
        .await
        .unwrap_err();

    assert!(
        matches!(error.dispatched_source(), PlatformWalletError::InvalidIdentityData(message)
            if message.contains("Document type \"missing\" not found")),
        "{error:?}"
    );
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error:?}"
    );
    assert!(signer.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn should_reject_unavailable_explicit_document_key_outside_wallet_lock() {
    let wallet = wallet_with_signing_keys().await;
    let signer = lock_checking_signer(wallet.identity());
    let error = wallet
        .identity()
        .resolve_authentication_signing_key(
            &Identifier::default(),
            1,
            &super::super::dashpay_contract().unwrap(),
            "contactRequest",
            &signer,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, PlatformWalletError::Sdk(dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(ref message)))
            if message.starts_with(crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX)),
        "{error:?}"
    );
}

#[test]
fn should_refuse_values_that_are_not_a_json_object() {
    let error = values_from_json("[1, 2]").unwrap_err();
    assert!(
        matches!(error, PlatformWalletError::InvalidIdentityData(ref message)
            if message.contains("JSON object")),
        "{error:?}"
    );
}

#[test]
fn should_take_the_creation_time_out_of_the_values() {
    let mut properties = serde_json::json!({ "encryptedPayload": "33" });

    let (values, created_at) = values_from_json(&properties.to_string()).expect("parses");
    assert_eq!(created_at, None);
    assert_eq!(
        values.get("encryptedPayload"),
        Some(&Value::Text("33".to_string()))
    );

    properties["$createdAt"] = serde_json::json!(1_700_000_000_000u64);
    let (values, created_at) = values_from_json(&properties.to_string()).expect("parses");
    assert_eq!(created_at, Some(1_700_000_000_000));
    assert!(!values.contains_key("$createdAt"));

    properties["$createdAt"] = serde_json::json!("yesterday");
    let error = values_from_json(&properties.to_string()).unwrap_err();
    assert!(
        matches!(error, PlatformWalletError::InvalidIdentityData(ref message)
            if message.contains("must be a number of milliseconds")),
        "{error:?}"
    );
}

use super::super::key_selection::tests::{bound_key, identity, key};
use super::super::signing_key::tests::KeyFilter;
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
use dpp::identity::KeyType;

const CONTRACT: [u8; 32] = [0xDA; 32];

fn scope() -> SigningScope<'static> {
    SigningScope::DocumentType {
        contract_id: Identifier::from(CONTRACT),
        document_type_name: "note",
    }
}

fn pick(identity: &Identity, requirement: SecurityLevel) -> Option<u32> {
    document_signing_key(
        identity,
        &KeyFilter(|_| true),
        requirement,
        scope(),
        &StoppedKeyTypes::none(),
    )
    .unwrap()
    .map(|key| key.id())
}

#[tokio::test]
async fn should_sign_a_document_write_for_an_identity_holding_only_hash160_keys() {
    use dpp::bls::native_bls::NativeBlsModule;
    use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
    use dpp::data_contracts::SystemDataContract;
    use dpp::document::DocumentV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
    use dpp::state_transition::batch_transition::BatchTransition;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::util::hash::ripemd160_sha256;
    use dpp::version::PlatformVersion;
    use simple_signer::signer::SimpleSigner;

    // The default key layout of identities older Dash Evo Tool versions created: every
    // key a HASH160 of its public key
    let platform_version = PlatformVersion::latest();
    let mut signer = SimpleSigner::default();
    let keys: Vec<IdentityPublicKey> = [
        (0, SecurityLevel::MASTER),
        (1, SecurityLevel::CRITICAL),
        (2, SecurityLevel::HIGH),
    ]
    .into_iter()
    .map(|(id, security_level)| {
        let private_key = [id as u8 + 1; 32];
        let secret = EcdsaSecretKey::from_bytes(&private_key).expect("a valid secret key");
        let public_key = secret.public_key().to_compressed();
        let key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level,
            contract_bounds: None,
            key_type: KeyType::ECDSA_HASH160,
            read_only: false,
            data: BinaryData::new(ripemd160_sha256(&public_key).to_vec()),
            disabled_at: None,
        });
        signer.add_identity_public_key(key.clone(), private_key);
        key
    })
    .collect();
    let identity = identity(keys);

    let dashpay = load_system_data_contract(SystemDataContract::Dashpay, platform_version)
        .expect("the DashPay contract loads");
    let profile = dashpay
        .document_type_for_name("profile")
        .expect("the profile type");
    let key = document_signing_key(
        &identity,
        &signer,
        profile.security_level_requirement(),
        SigningScope::DocumentCreate {
            document_type: profile,
        },
        &StoppedKeyTypes::none(),
    )
    .expect("the signer reaches the keys")
    .expect("a HASH160 key signs a document write");
    assert_eq!(key.id(), 2, "the HIGH key, as the profile type requires");

    let document = Document::V0(DocumentV0 {
        id: Identifier::from([7; 32]),
        owner_id: identity.id(),
        properties: BTreeMap::from([("displayName".to_string(), Value::Text("Alice".to_string()))]),
        ..Default::default()
    });
    let transition = BatchTransition::new_document_creation_transition_from_document(
        document,
        profile,
        [9; 32],
        key,
        1,
        0,
        None,
        &signer,
        platform_version,
        None,
    )
    .await
    .expect("the HASH160 key signs the batch");
    transition
        .verify_identity_signed_signature(key, &NativeBlsModule, platform_version)
        .expect("Platform verifies the signature by the HASH160 key");
}

fn bound_elsewhere(id: u32, level: SecurityLevel) -> IdentityPublicKey {
    bound_key(
        id,
        level,
        Some(ContractBounds::SingleContract {
            id: Identifier::from([0x0E; 32]),
        }),
    )
}

#[test]
fn should_choose_a_document_key_whose_bounds_cover_the_document_type() {
    let identity = identity(vec![
        bound_elsewhere(1, SecurityLevel::CRITICAL),
        key(2, SecurityLevel::HIGH),
    ]);
    assert_eq!(pick(&identity, SecurityLevel::HIGH), Some(2));
}

#[test]
fn should_choose_an_unlimited_document_key_before_a_limited_one() {
    let identity = identity(vec![
        key(1, SecurityLevel::CRITICAL).with_limits(Some(1_000), None),
        key(2, SecurityLevel::HIGH),
    ]);
    assert_eq!(pick(&identity, SecurityLevel::HIGH), Some(2));
}

#[test]
fn should_choose_only_levels_the_document_type_accepts() {
    let identity = identity(vec![
        key(0, SecurityLevel::MASTER),
        key(1, SecurityLevel::MEDIUM),
        key(2, SecurityLevel::HIGH),
    ]);
    assert_eq!(pick(&identity, SecurityLevel::HIGH), Some(2));
    assert_eq!(pick(&identity, SecurityLevel::CRITICAL), None);
    assert_eq!(pick(&identity, SecurityLevel::MEDIUM), Some(1));
}

#[test]
fn should_refuse_an_explicit_document_key_platform_would_refuse() {
    let check = |key: &IdentityPublicKey| {
        check_document_signing_key(key, &KeyFilter(|_| true), SecurityLevel::HIGH, scope())
    };
    check(&key(1, SecurityLevel::HIGH)).expect("a HIGH key meets a HIGH requirement");
    assert!(
        check(&key(1, SecurityLevel::MEDIUM)).is_err(),
        "MEDIUM is below the requirement"
    );
    assert!(
        check(&bound_elsewhere(1, SecurityLevel::HIGH)).is_err(),
        "the key is bound to another contract"
    );
    assert!(
        check(&key(1, SecurityLevel::HIGH).with_limits(None, Some(1))).is_err(),
        "the key has expired"
    );
    for key_type in [
        KeyType::ECDSA_HASH160,
        KeyType::BLS12_381,
        KeyType::ML_DSA_65,
    ] {
        let mut explicit = key(1, SecurityLevel::HIGH);
        explicit.set_key_type(key_type);
        check(&explicit).expect("Platform verifies a signature by this key type");
    }
    let mut eddsa = key(1, SecurityLevel::HIGH);
    eddsa.set_key_type(KeyType::EDDSA_25519_HASH160);
    assert!(
        check(&eddsa).is_err(),
        "Platform cannot verify an identity signature by this key type"
    );
}
